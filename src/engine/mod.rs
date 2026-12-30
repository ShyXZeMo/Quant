//! Synchronous, deterministic state machine. No wall clock, network or database.
mod account;
mod adaptive;
mod confirmation_frame;
mod evidence;
pub(crate) mod layered;
mod learning;
mod lots;
mod orders;
mod performance;
pub use performance::{Monitor, Outcome};
mod qualification;
mod risk;
mod signals;
mod sizing;
pub(crate) use sizing::preview;

pub use account::{Account, Position, Stats, money};
pub use orders::*;

use crate::{
    config::Job,
    domain::{Bar, Side},
    market::{EventCursor, Market, validate_next},
    strategy::{Plan, State, Var},
};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
pub(crate) use signals::Confirmation;
use sizing::Inputs;

#[derive(Clone, Serialize, Deserialize)]
pub struct Engine {
    pub account: Account,
    pub last: Option<Bar>,
    pub samples: u64,
    pub signals: u64,
    pub orders: u64,
    pub cancelled: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) latest: Option<serde_json::Value>,
    #[serde(skip)]
    pub(crate) explain: bool,
    #[serde(skip)]
    pub(crate) risk_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) evaluated_ms: Option<i64>,
    market: Market,
    events: EventCursor,
    confirmation: Confirmation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adaptive: Option<Box<adaptive::Clock>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    qualification: Option<Box<qualification::Qualification>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    learning: Option<Box<learning::Clock>>,
}

impl Engine {
    /// Backfill indicators and account risk in time order. Drop only
    /// provisional entry state so a retest or confirmation cannot carry a
    /// pre-disconnect setup over the live boundary.
    pub(crate) fn set_risk_only(&mut self, blocked: bool) {
        if blocked || self.risk_only {
            self.confirmation.discard_pending();
            if let Some(q) = &mut self.qualification {
                q.discard_pending();
            }
            if let Some(c) = &mut self.learning {
                c.discard_pending();
            }
            if let Some(c) = &mut self.adaptive {
                c.discard_pending();
            }
        }
        self.risk_only = blocked;
    }
    pub fn new(job: &Job, plan: &Plan) -> Self {
        let capital = job.simulation.capital;
        let mut engine = Self {
            account: Account::new(capital),
            last: None,
            samples: 0,
            signals: 0,
            orders: 0,
            cancelled: 0,
            latest: None,
            explain: false,
            risk_only: false,
            evaluated_ms: None,
            market: Market::new(plan, job.data.interval_secs),
            confirmation: Confirmation::default(),
            adaptive: adaptive::Clock::new(job),
            learning: learning::Clock::new(job, plan),
            qualification: job
                .strategy
                .execution
                .as_ref()
                .filter(|e| e.setup.is_some() || e.confirmation.is_some())
                .map(|_| Box::default()),
            events: EventCursor::default(),
        };
        if !job.data.warmup_5m.is_empty() {
            engine.market.prime(plan, &job.data);
            if let Some(frames) = &mut engine.qualification {
                for &bar in &job.data.warmup_5m {
                    frames.observe(plan, bar, 300);
                }
            }
        }
        engine
    }

    fn observe(&mut self, job: &Job, plan: &Plan, bar: Bar, equity: f64) -> (State, bool) {
        let now = bar.visible();
        let mut state = State::default();
        state.set(Var::Equity, equity);
        state.set(Var::Price, bar.close);
        state.set(Var::Mark, bar.mark());
        let fresh = self.events.advance(
            job.strategy.events.as_ref(),
            &job.data.events,
            now,
            &mut state,
        );
        self.market.push(plan, &job.data, bar, &mut state);
        let score_ready = job
            .strategy
            .scores
            .as_ref()
            .zip(plan.scores.as_ref())
            .is_none_or(|(cfg, sc)| cfg.read(sc, &self.market, &mut state));
        let model_ready = !plan.uses_model() || plan.infer(&self.market, &mut state, now).is_some();
        (
            state,
            fresh && score_ready && model_ready && self.market.links_ready(),
        )
    }

    pub(crate) fn current_factor(&self, slot: usize) -> Option<f64> {
        use crate::strategy::{Clock, Frames};
        self.market.value(Clock::Current, slot)
    }

    pub fn advance(
        &mut self,
        job: &Job,
        plan: &Plan,
        bar: Bar,
        receipts: &[Receipt],
    ) -> Result<Step> {
        self.advance_on(job, plan, bar, job.data.signal(bar)?, receipts)
    }

    /// A signal venue supplies indicators only. Cash, sizing, stops and
    /// receipts always use the executing contract.
    pub(crate) fn advance_on(
        &mut self,
        job: &Job,
        plan: &Plan,
        bar: Bar,
        signal: Bar,
        receipts: &[Receipt],
    ) -> Result<Step> {
        ensure!(signal.ts == bar.ts, "信号和执行行情的收盘边界不同");
        if self.last.is_none() {
            job.data.verify_boundary(bar.ts)?;
        }
        validate_next(self.last, bar, job.data.interval_secs)?;
        let mut risk = bar;
        // Already-observed extrema must not be applied to a position that
        // was opened later in this sample.
        if self.evaluated_ms.is_some() {
            risk.open = bar.close;
            risk.low = bar.close;
            risk.high = bar.close;
        }
        let result = self.evaluate(job, plan, [bar, signal, risk], receipts, None)?;
        self.evaluated_ms = None;
        self.samples += 1;
        self.last = Some(bar);
        Ok(result)
    }

    /// Evaluate a real trade snapshot without closing a candle, advancing
    /// warm-up counts, or appending the forming bar to the historical tape.
    pub(crate) fn intrabar(
        &mut self,
        job: &Job,
        plan: &Plan,
        bar: Bar,
        at_ms: i64,
        receipts: &[Receipt],
    ) -> Result<Step> {
        ensure!(
            job.strategy.timing == crate::strategy::Timing::Intrabar
                && self.evaluated_ms.is_none_or(|t| at_ms > t),
            "盘中成交时间重复或要求收盘确认"
        );
        self.ordered(job, plan, [bar, bar], at_ms, receipts)
    }
    /// The caller consumed a de-duplicated exchange sequence. Two distinct
    /// trades may share the same timestamp. A close-only strategy still
    /// needs its main candle before it can emit a closed-candle signal.
    pub(crate) fn ordered(
        &mut self,
        job: &Job,
        plan: &Plan,
        pair: [Bar; 2],
        at_ms: i64,
        receipts: &[Receipt],
    ) -> Result<Step> {
        let [bar, signal] = pair;
        let start = self.last.context("盘中评估缺少已收盘行情")?.ts;
        ensure!(
            at_ms / 1000 == bar.ts
                && signal.ts == bar.ts
                && bar.ts >= start
                && bar.ts < start + i64::from(job.data.interval_secs)
                && self.evaluated_ms.is_none_or(|t| at_ms >= t)
                && bar.funding_bps.is_none(),
            "盘中成交时间无效、重复或不在当前采样窗口"
        );
        bar.validate(1)?;
        signal.validate(1)?;
        let elapsed = (bar.ts - start) as u32;
        let preview = self.market.forming(elapsed);
        let closed = std::mem::replace(&mut self.market, preview);
        let mut risk = bar;
        // Risk sees the newly observed trade price. Indicator and wick
        // calculations use the cumulative OHLCV, including all trades.
        risk.open = bar.close;
        risk.low = bar.close;
        risk.high = bar.close;
        let result = self.evaluate(job, plan, [bar, signal, risk], receipts, Some(at_ms));
        self.market = closed;
        if result.is_ok() {
            self.evaluated_ms = Some(at_ms);
        }
        result
    }

    /// Advance time on a certified empty interval without using the last
    /// stale quote as a new signal or an execution price.
    pub(crate) fn idle(
        &mut self,
        job: &Job,
        plan: &Plan,
        bar: Bar,
        signal: Bar,
        receipts: &[Receipt],
    ) -> Result<Step> {
        validate_next(self.last, bar, job.data.interval_secs)?;
        let mut s = self.receive(job, bar, bar.ts * 1000, receipts)?;
        self.observe(job, plan, signal, s.point.equity);
        self.evaluated_ms = None;
        self.samples += 1;
        self.last = Some(bar);
        s.observed_ms = None;
        Ok(s)
    }
    pub(crate) fn retime(&mut self, step: u32) {
        self.market.set_interval(step);
    }
    /// Settlement without a strategy evaluation. A 200 ms signal timer must
    /// neither miss a paper fill nor re-submit an order during a partial fill.
    pub(crate) fn receive(
        &mut self,
        job: &Job,
        bar: Bar,
        ms: i64,
        receipts: &[Receipt],
    ) -> Result<Step> {
        let mut fills = Vec::with_capacity(receipts.len());
        self.account.begin(
            self.last.context("缺少收盘行情")?.ts,
            bar.open,
            job.instrument.units(),
        );
        for r in receipts {
            fills.push(self.account.apply(job, r, bar.visible())?);
        }
        if let Some(clock) = &mut self.learning {
            clock.settle(&fills);
        }
        let point = self.account.mark(job, bar)?;
        self.evaluated_ms = Some(ms);
        Ok(Step {
            observed_ms: Some(ms),
            fills,
            orders: vec![],
            cancelled: vec![],
            signal: None,
            point,
        })
    }
    fn evaluate(
        &mut self,
        job: &Job,
        plan: &Plan,
        prices: [Bar; 3],
        receipts: &[Receipt],
        at_ms: Option<i64>,
    ) -> Result<Step> {
        let [bar, signal, risk] = prices;
        let now = bar.visible();
        let start = self
            .last
            .map_or(bar.ts - i64::from(job.data.interval_secs), |v| v.ts);
        let unit = job.instrument.units();
        self.account.begin(start, bar.open, unit);
        let mut fills = Vec::with_capacity(receipts.len());
        for r in receipts {
            fills.push(self.account.apply(job, r, now)?);
        }
        let point = self.account.mark(job, bar)?;
        let (mut state, ready) = self.observe(job, plan, signal, point.equity);
        let closed = at_ms.is_none();
        let raw = self.confirmation.decide(plan, &self.market, signal, &state);
        let raw = raw.filter(|_| !self.risk_only);
        let (raw, candidate) = if let Some(clock) = &mut self.qualification {
            let signal = clock.update(plan, &self.market, signal, job.data.interval_secs, raw)?;
            (signal.as_ref().map(|s| s.side), signal)
        } else {
            (raw, None)
        };
        let learned =
            if let (Some(clock), Some(components)) = (&mut self.learning, &plan.components) {
                clock.settle(&fills);
                Some(clock.decide(
                    learning::Observation {
                        job,
                        components,
                        account: &self.account,
                        bar,
                        signal,
                        state: &mut state,
                        closed,
                    },
                    raw,
                )?)
            } else {
                None
            };
        let raw = learned.map_or(raw, |v| v.side);
        let started = job
            .data
            .trade_from
            .is_none_or(|t| bar.ts > t || (at_ms.is_some() && bar.ts == t));
        let raw = raw.filter(|_| started && !self.risk_only);
        let allow = ready && started && !self.risk_only;
        let flow = self
            .adaptive
            .as_mut()
            .map(|clock| {
                let free = self
                    .account
                    .legs
                    .each_ref()
                    .map(|leg| leg.position.is_none() && leg.order.is_none());
                clock.preview_elapsed = at_ms.map(|_| (bar.ts - start) as u32);
                clock.decide(
                    job,
                    signal,
                    raw,
                    free,
                    allow
                        && !self.account.paused
                        && !self.account.liquidating
                        && !self.market.flagged,
                )
            })
            .transpose()?;
        let raw = flow.map_or(raw, |f| f.side).filter(|_| !self.risk_only);
        if self.risk_only {
            self.set_risk_only(true);
        }
        state.set(Var::Price, bar.close);
        state.set(Var::Mark, bar.mark());
        let inputs = Inputs {
            flow,
            job,
            plan,
            market: &self.market,
            primary: candidate.as_ref().is_none_or(|s| s.primary),
            grade: learned.map_or(1., |v| v.grade)
                * if flow.and_then(|v| v.intent).is_some_and(|p| p.reduced) {
                    0.2
                } else {
                    candidate.as_ref().map_or(1., |s| s.grade)
                },
            bar: risk,
            state,
        };
        if self.explain {
            self.latest = Some(inputs.requirements(&self.account, allow, at_ms, raw));
        }
        let (orders, cancelled, mut signal) = inputs.decide(&mut self.account, raw, allow);
        if let Some(clock) = &mut self.learning
            && let Some(d) = learned
        {
            clock.submitted(&orders, d);
        }
        if let (Some(candidate), Some(evidence)) =
            (candidate, signal.as_mut().and_then(|s| s.evidence.as_mut()))
        {
            evidence["qualification"] = candidate.evidence();
        }
        if let (Some(value), Some(evidence)) =
            (learned, signal.as_mut().and_then(|s| s.evidence.as_mut()))
        {
            evidence["components"] = serde_json::to_value(value)?;
        }
        self.signals += u64::from(signal.is_some());
        self.orders += orders.len() as u64;
        self.cancelled += cancelled.len() as u64;
        Ok(Step {
            observed_ms: at_ms,
            fills,
            orders,
            cancelled,
            signal,
            point,
        })
    }

    pub fn exposure(&self) -> [i64; 2] {
        Side::BOTH.map(|side| self.account.lots(side))
    }
}

#[cfg(test)]
mod forming_tests {
    use super::*;
    #[test]
    fn partial_ticks_cannot_move_a_close_strategy_or_double_count_indicators() -> Result<()> {
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        let first = job.data.bars[0];
        let second = job.data.bars[1];
        job.data.trade_from = Some(second.ts);
        let plan = job.compile()?;
        let mut closed = Engine::new(&job, &plan);
        closed.advance(&job, &plan, first, &[])?;
        let mut tick = second;
        tick.ts = first.ts;
        let before = serde_json::to_value(&closed)?;
        assert!(
            closed
                .intrabar(&job, &plan, tick, first.ts * 1000 + 30, &[])
                .is_err()
        );
        assert_eq!(serde_json::to_value(&closed)?, before);
        job.strategy.period_secs = 180;
        job.strategy.timing = crate::strategy::Timing::Intrabar;
        let plan = job.compile()?;
        let mut growing = Engine::new(&job, &plan);
        growing.advance(&job, &plan, first, &[])?;
        let mut reference = growing.clone();
        let initial = serde_json::to_value(&growing.market)?;
        for i in 1..=50 {
            tick.volume = i as f64;
            growing.intrabar(&job, &plan, tick, first.ts * 1000 + i * 20 - 1, &[])?;
            assert_eq!(growing.samples, 1);
        }
        assert_eq!(serde_json::to_value(&growing.market)?, initial);
        growing.advance(&job, &plan, second, &[])?;
        reference.advance(&job, &plan, second, &[])?;
        assert_eq!(growing.samples, 2);
        assert_eq!(
            serde_json::to_value(&growing.market)?,
            serde_json::to_value(&reference.market)?
        );
        Ok(())
    }
}

#[cfg(test)]
mod learning_tests;
