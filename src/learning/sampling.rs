//! Project a partial candle off the committed tracker. This uses the same
//! bound indicators, groups and score expressions as the normal engine.
use super::{FeatureClock, Frame};
use crate::{
    domain::Bar,
    strategy::{Clock, Frames, Plan, State, Timing, Tracker, Var},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

struct View<'a> {
    tracker: &'a Tracker,
    closed: bool,
    prior: &'a [Option<f64>],
}
impl Frames for View<'_> {
    fn value(&self, clock: Clock, slot: usize) -> Option<f64> {
        match clock {
            Clock::Current if !self.closed => self.tracker.preview()[slot],
            Clock::Previous => self.prior[slot],
            Clock::Current | Clock::Clean => self.tracker.confirmed()[slot],
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Sampler {
    tracker: Tracker,
    pending: Option<Bar>,
    partial: Option<Bar>,
    last: Option<i64>,
    seen: bool,
    // A commit starts a clean partial bar, but the close just committed
    // belongs to the previous bar for the first-signal rule.
    #[serde(default)]
    seen_at_close: bool,
    history: FeatureClock,
    prior: Vec<Option<f64>>,
}

impl Sampler {
    pub fn new(plan: &Plan) -> Result<Self> {
        let s = &plan.strategy;
        ensure!(
            s.references.is_empty()
                && s.events.is_none()
                && plan.periods.is_empty()
                && plan.wick.is_none(),
            "独立信号时钟需要同一主周期的行情和指标。多周期、影线清洗与事件请用常规时钟"
        );
        Ok(Self {
            tracker: plan.library.tracker(),
            pending: None,
            partial: None,
            last: None,
            seen: false,
            seen_at_close: false,
            history: FeatureClock::default(),
            prior: vec![None; plan.library.len()],
        })
    }
    pub fn frame(&self) -> Option<Frame> {
        self.history.last
    }
    pub fn commit(&mut self, plan: &Plan, bar: Bar, base: i64) {
        self.commit_with_interest(plan, bar, base, &[])
    }
    pub fn commit_with_interest(
        &mut self,
        plan: &Plan,
        bar: Bar,
        base: i64,
        interest: &[crate::market::OpenInterest],
    ) {
        let period = i64::from(plan.strategy.period_secs);
        if self.last.is_some_and(|t| t + base != bar.ts) {
            self.pending = None;
            self.tracker = plan.library.tracker();
            self.seen = false;
        }
        self.last = Some(bar.ts);
        self.partial = None;
        if (bar.ts - base) % period == 0 {
            self.pending = Some(bar);
        } else if let Some(p) = &mut self.pending {
            p.extend(bar);
        }
        if bar.ts % period == 0 {
            self.seen_at_close = std::mem::take(&mut self.seen);
            if let Some(p) = self.pending.take() {
                self.prior.copy_from_slice(self.tracker.confirmed());
                self.tracker
                    .sample_with_interest(&plan.library, p, interest, true);
                self.history.push(p, period);
            }
        }
    }
    pub fn evaluate(&mut self, plan: &Plan, bar: Bar, equity: f64, closed: bool) -> Option<i8> {
        self.read(plan, bar, equity, closed, false, &[])
    }
    /// A forming candle is cumulative. Never append it permanently to the
    /// confirmed prefix, even when a signal fires and consumes the first gate.
    pub(crate) fn preview(&mut self, plan: &Plan, bar: Bar, equity: f64) -> Option<i8> {
        self.signal(plan, bar, equity, false, true, &[])
    }
    pub(crate) fn signal(
        &mut self,
        plan: &Plan,
        bar: Bar,
        equity: f64,
        closed: bool,
        forming: bool,
        interest: &[crate::market::OpenInterest],
    ) -> Option<i8> {
        if !forming {
            return self.read(plan, bar, equity, closed, false, interest);
        }
        let prior = self.partial;
        let signal = self.read(plan, bar, equity, false, true, interest);
        self.partial = prior;
        signal
    }
    fn read(
        &mut self,
        plan: &Plan,
        bar: Bar,
        equity: f64,
        closed: bool,
        forming: bool,
        interest: &[crate::market::OpenInterest],
    ) -> Option<i8> {
        let s = &plan.strategy;
        let triggered = if closed {
            self.seen_at_close
        } else {
            self.seen
        };
        if triggered && s.first || self.tracker.count < s.warmup.max(s.clean_warmup) {
            return None;
        }
        if !closed {
            if s.timing != Timing::Intrabar {
                return None;
            }
            let cursor = self.last?;
            let period = i64::from(s.period_secs);
            let observed = bar.ts - i64::from(!forming);
            if cursor / period != observed / period || cursor > observed {
                return None;
            }
            if let Some(p) = &mut self.partial {
                p.extend(bar);
            } else if let Some(mut p) = self.pending {
                p.extend(bar);
                self.partial = Some(p);
            } else if cursor % period == 0 {
                self.partial = Some(bar);
            } else {
                return None;
            }
            self.tracker
                .sample_with_interest(&plan.library, self.partial?, interest, false);
        }
        let frames = View {
            tracker: &self.tracker,
            closed,
            prior: if closed {
                &self.prior
            } else {
                self.tracker.confirmed()
            },
        };
        let mut state = State::default();
        state.set(Var::Equity, equity);
        state.set(Var::Price, bar.close);
        state.set(Var::Mark, bar.mark());
        if let Some((cfg, sc)) = s.scores.as_ref().zip(plan.scores.as_ref())
            && !cfg.read(sc, &frames, &mut state)
        {
            return None;
        }
        if plan.uses_model() {
            plan.infer(&frames, &mut state, bar.visible())?;
        }
        if !plan.market.evaluate(&frames, &state)? {
            return None;
        }
        let buy = plan.entries[0].evaluate(&frames, &state) == Some(true);
        let sell = plan.entries[1].evaluate(&frames, &state) == Some(true);
        if buy == sell {
            return None;
        }
        self.seen = !closed;
        Some(if buy { 1 } else { -1 })
    }
}
