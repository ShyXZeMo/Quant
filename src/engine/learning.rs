//! Optional strategy components on the normal execution clock. Training
//! consumes each closed sample once, including across engine checkpoints.
use super::{Account, Action, Fill, Order};
use crate::{
    config::Job,
    domain::{Bar, Side},
    learning::{
        Bound, FeatureClock, PriceModel, Ranking, Relative,
        book::Admission,
        recovery::{Exposure, Outcome, Path, PendingOutcomes, Recovery},
        release::{Levels, allocation},
        screen::{Impulse, Screening, Watch},
    },
    strategy::{Plan, State, Var},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Leg {
    memory: Vec<f64>,
    path: Path,
    labels: PendingOutcomes,
    initial_atr: f64,
    peak: f64,
    reduced: i64,
    levels: Levels,
    scheduled: i64,
    pending_goal: Option<(u64, f64)>,
    goal: f64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Clock {
    features: FeatureClock,
    candle: Option<Bar>,
    five: Option<Bar>,
    recent: VecDeque<[f64; 6]>,
    pair: VecDeque<[f64; 2]>,
    spread: Option<f64>,
    screen: Screening,
    price: Ranking,
    confirm: Option<Watch>,
    legs: [Leg; 2],
    outcomes: Vec<Outcome>,
    group: i64,
    recovery: Recovery,
    invalid: bool,
    // At most one observation of each kind per base candle. Repeated
    // intrabar decisions use the last closed fit, even across a restart.
    #[serde(default)]
    forming_signal: Option<i8>,
    #[serde(default)]
    forming_price: Option<i8>,
}
#[derive(Clone, Copy, Serialize)]
pub(super) struct Decision {
    pub side: Option<Side>,
    pub grade: f64,
    pub net_bps: f64,
    pub rank: Option<f64>,
    pub percentile: Option<f64>,
    pub score: Option<f64>,
    pub warning: bool,
    pub recovery: [Option<f64>; 2],
}
impl Default for Decision {
    fn default() -> Self {
        Self {
            side: None,
            grade: 1.,
            net_bps: 0.,
            rank: None,
            percentile: None,
            score: None,
            warning: false,
            recovery: [None; 2],
        }
    }
}
fn aggregate(slot: &mut Option<Bar>, bar: Bar, period: i64, step: i64) -> Option<Bar> {
    if (bar.ts - step) % period == 0 {
        *slot = Some(bar);
    } else if let Some(current) = slot {
        current.extend(bar);
    }
    if bar.ts % period == 0 {
        slot.take()
    } else {
        None
    }
}

pub(super) struct Observation<'a> {
    pub job: &'a Job,
    pub components: &'a Bound,
    pub account: &'a Account,
    pub bar: Bar,
    pub signal: Bar,
    pub state: &'a mut State,
    pub closed: bool,
}

impl Clock {
    pub(super) fn discard_pending(&mut self) {
        self.forming_signal = None;
        self.forming_price = None;
        self.confirm = None;
        self.screen.discard_pending();
    }
    pub fn new(job: &Job, plan: &Plan) -> Option<Box<Self>> {
        let bound = plan.components.as_ref()?;
        let mut c = Box::new(Self::default());
        for &b in &job.data.warmup_5m {
            if c.ingest(job, bound, b, 300).is_err() {
                c.invalid = true;
                break;
            }
        }
        Some(c)
    }

    fn ingest(&mut self, job: &Job, bound: &Bound, b: Bar, step: i64) -> Result<()> {
        let period = i64::from(job.strategy.period_secs);
        if period % step == 0
            && let Some(k) = aggregate(&mut self.candle, b, period, step)
        {
            self.features.push(k, period);
        }
        if let Some(k) = aggregate(&mut self.five, b, 300, step) {
            self.recent
                .push_back([k.ts as f64, k.open, k.high, k.low, k.close, k.volume]);
            if self.recent.len() > 21 {
                self.recent.pop_front();
            }
            if bound.filter.config.reference.is_some() {
                let series = &job.data.cross;
                let i = series
                    .binary_search_by_key(&k.ts, |x| x.ts)
                    .ok()
                    .with_context(|| format!("校准缺少 {} 的参照行情", k.ts))?;
                let row = series[i];
                self.pair.push_back([k.close, row.reference]);
                if self.pair.len() > 49 {
                    self.pair.pop_front();
                }
                if k.ts % 3600 == 0 && bound.filter.config.basis.is_some() {
                    let [spot, peer] = row.spot.context("校准缺少同一时点的现货小时线")?;
                    self.spread = Some((k.close / spot - 1.) - (row.reference / peer - 1.));
                }
            }
        }
        Ok(())
    }

    fn cross(&self) -> Option<Relative> {
        if self.pair.len() < 49 {
            return None;
        }
        let [x, y] = self.pair[0];
        let [a, b] = self.pair[48];
        Some(Relative {
            spread: self.spread.unwrap_or_default(),
            reference_return: (b / self.pair[36][1]).ln(),
            relative_return: (a / x).ln() - (b / y).ln(),
        })
    }
    // Bind a target to the accepted order, not to a candidate which may
    // fail account checks. Only its own first fill activates the target.
    pub fn submitted(&mut self, orders: &[Order], decision: Decision) {
        for order in orders.iter().filter(|o| o.action == Action::Open) {
            let leg = &mut self.legs[order.side.index()];
            leg.pending_goal = (decision.side == Some(order.side) && decision.net_bps > 0.)
                .then_some((order.id, decision.net_bps));
        }
    }
    pub fn settle(&mut self, fills: &[Fill]) {
        for fill in fills {
            let leg = &mut self.legs[fill.side.index()];
            if fill.action == Action::Open
                && let Some((id, goal)) = leg.pending_goal.take()
                && id == fill.order_id
            {
                leg.goal = goal;
            }
            if let Some(net) = fill.trade_net {
                let old = std::mem::take(leg);
                self.group += 1;
                let rows = old.labels.settle(self.group, fill.visible_at as f64, net);
                if !rows.is_empty() {
                    let old_len = self.outcomes.len();
                    self.outcomes.extend(rows);
                    if old_len > 0 && self.outcomes[old_len].at < self.outcomes[old_len - 1].at {
                        self.outcomes.sort_by(|x, y| x.at.total_cmp(&y.at));
                    }
                }
            } else if !fill.action.increase() {
                leg.reduced += fill.lots;
            }
        }
    }

    fn exposure(&mut self, obs: &mut Observation, decision: &mut Decision) -> Result<()> {
        let closed = obs.closed;
        let Observation {
            job,
            components,
            account,
            bar,
            state,
            ..
        } = obs;
        let cfg = job
            .strategy
            .stages
            .components
            .as_ref()
            .context("缺少校准组件")?;
        if cfg.recovery.is_none()
            && cfg.protection.is_empty()
            && self.legs.iter().all(|leg| leg.goal == 0.)
        {
            return Ok(());
        }
        let Some(f) = self.features.last else {
            return Ok(());
        };
        let period = i64::from(job.strategy.period_secs);
        let sim = &job.simulation;
        if closed && let Some(c) = &cfg.recovery {
            let (from, _) = c.fit.window.bounds(bar.ts)?;
            let expired = self.outcomes.partition_point(|x| x.at < from as f64);
            if expired > 0 {
                self.outcomes.drain(..expired);
            }
        }
        for side in Side::BOTH {
            let i = side.index();
            let Some(p) = &account.legs[i].position else {
                continue;
            };
            let leg = &mut self.legs[i];
            if leg.initial_atr == 0. {
                leg.initial_atr = f.atr;
            }
            let t = bar.ts as f64;
            let age = t - p.opened_at as f64;
            if age <= 0. {
                continue;
            }
            let d = side.sign();
            let gain = 100. * d * (bar.close * (1. - d * sim.spread_bps / 20000.) - p.avg) / p.avg;
            let exit = bar.close * (1. - d * sim.friction());
            let units = p.lots as f64 * job.instrument.units();
            let net =
                ((exit - p.avg) * d - exit * sim.fee()) * units + p.banked - p.fees - p.funding;
            leg.peak = leg.peak.max(gain);
            let mut probability = None;
            if closed && let Some(c) = &cfg.recovery {
                leg.path.observe(t, gain, c.threshold);
                leg.labels.observe(net);
                let risk = if p.initial_risk > 0. {
                    p.initial_risk / units
                } else {
                    leg.initial_atr
                };
                if f.ts == bar.ts && age >= f64::from(c.min_secs) && gain <= -c.threshold {
                    let held = Exposure {
                        side: d as i8,
                        start: p.opened_at as f64,
                        entry: p.avg,
                        stop: p.avg - d * risk,
                        atr: leg.initial_atr,
                        events: [0.; 4],
                    };
                    if let Some(x) = leg.path.features(&held, &f) {
                        self.recovery.update(&c.fit, &self.outcomes, bar.ts)?;
                        probability = self.recovery.probability(&x);
                        leg.labels.checkpoint(t, x);
                    }
                }
            }
            decision.recovery[i] = probability;
            let total = p.lots + leg.reduced;
            let realized_pct = 100. * net / (total as f64 * job.instrument.units() * p.avg);
            let output = [Var::ReduceLong, Var::ReduceShort][i];
            if leg.goal > 0. && realized_pct * 100. >= leg.goal {
                state.set(output, 1.);
                continue;
            }
            if cfg.protection.is_empty() {
                continue;
            }
            let sold = leg.reduced as f64 / total as f64;
            let input = [
                t,
                age,
                d,
                period as f64,
                gain,
                leg.peak,
                realized_pct,
                if p.adds > 0 { p.last_add as f64 } else { 0. },
                sold,
                0.,
                leg.levels.level as f64,
                f64::from(probability.is_some()),
                probability.unwrap_or_default(),
            ];
            let n = if cfg.recovery.is_some() { 13 } else { 11 };
            if leg.memory.is_empty() {
                leg.memory = components.protection.blank();
            }
            leg.memory[n..n + 3].fill(0.);
            let action = components
                .protection
                .evaluate(&input[..n], &mut leg.memory)?;
            let mut reduce = if action[0] != 0. { 1. } else { action[1] };
            ensure!((0.0..=1.).contains(&reduce), "保护阶段的减仓占比越界");
            if action[2] != 0.
                && reduce < 1.
                && account.legs[i].order.is_none()
                && let Some(ladder) = &cfg.ladder
            {
                let mut parts = Vec::new();
                let prior = leg.scheduled.max(leg.reduced);
                let marginal = 100. * (d * (exit - p.avg) - exit * sim.fee()) / p.avg;
                leg.levels.climb(
                    ladder,
                    total as u64,
                    prior as f64 / total as f64,
                    realized_pct,
                    marginal,
                    &mut parts,
                );
                leg.scheduled = (prior + parts.iter().sum::<u64>() as i64).min(total);
            }
            // Use confirmed fills for progress. An unfilled or cancelled
            // reduction remains due without consuming the same level twice.
            let outstanding = (leg.scheduled - leg.reduced).max(0) as f64 / p.lots as f64;
            reduce = (reduce + outstanding).min(1.);
            if reduce > 0. {
                state.set(output, reduce);
            }
        }
        Ok(())
    }

    pub fn decide(&mut self, mut obs: Observation, raw: Option<Side>) -> Result<Decision> {
        ensure!(!self.invalid, "组件预热缺少联动参照行情");
        let job = obs.job;
        let bound = obs.components;
        let b = obs.signal;
        let cfg = job
            .strategy
            .stages
            .components
            .as_ref()
            .context("缺少校准组件")?;
        let step = i64::from(job.data.interval_secs);
        let period = i64::from(job.strategy.period_secs);
        if obs.closed {
            self.ingest(job, bound, b, step)?;
        }
        let mut result = Decision::default();
        self.exposure(&mut obs, &mut result)?;
        let t = b.ts;
        let first = (t - step) as f64;
        let screen = &cfg.screen;
        if screen.direction.is_none()
            && screen.basis.is_none()
            && screen.reference.is_none()
            && screen.rules.is_empty()
            && cfg.confirmation.is_none()
            && cfg.price.is_none()
            && cfg.sizing.is_empty()
        {
            result.side = raw;
            return Ok(result);
        }
        if obs.closed {
            self.screen.observe(screen, t, first, b.close, step)?;
            if let Some(PriceModel::Rolling { calibration }) = &cfg.price {
                self.price.observe(calibration, t, first, b.close, step)?;
            }
        }
        let Some(frame) = self.features.last.filter(|f| f.directional_atr() > 0.) else {
            return Ok(result);
        };
        let relative = self.cross();
        if screen.reference.is_some()
            && (relative.is_none() || screen.basis.is_some() && self.spread.is_none())
        {
            return Ok(result);
        }
        let live_side = raw.map(|s| s.sign() as i8);
        // A partial pulse is actionable now, but its label horizon only
        // begins at the next observed close. Never count every tick as data.
        let observed = if obs.closed {
            live_side.or(self.forming_signal.take())
        } else {
            live_side
        };
        if let Some(raw) = observed {
            let pulse = Impulse {
                at: t,
                price: b.close,
                raw,
                side: raw,
                frame,
                rank: None,
                percentile: None,
            };
            let pulse = self.screen.measure(screen, pulse, relative, obs.closed)?;
            if !obs.closed && (screen.direction.is_some() || screen.basis.is_some()) {
                self.forming_signal.get_or_insert(raw);
            }
            if live_side.is_some() {
                self.screen.route(&bound.filter, pulse, period, relative)?;
            }
        }
        let mut recorded = false;
        if obs.closed
            && let Some(d) = self.forming_price.take()
            && let Some(PriceModel::Rolling { calibration }) = &cfg.price
        {
            self.price.sample(calibration, &frame, t, b.close, d)?;
            recorded = true;
        }
        let (pulse, d, score, warning) = if let Some(w) = &mut self.confirm {
            let Some(side) = w.update(
                cfg.confirmation.as_ref().context("缺少确认参数")?,
                t,
                b.close,
                b.mark(),
                raw.is_some(),
            ) else {
                return Ok(result);
            };
            let (pulse, score) = (w.pulse, w.score);
            self.confirm = None;
            (pulse, side, score, true)
        } else if let Some(pulse) = self.screen.take(t, b.close) {
            let mut value = 0.;
            if let Some(PriceModel::Rolling { calibration }) = &cfg.price {
                let rank = if obs.closed && !recorded {
                    self.price
                        .sample(calibration, &frame, t, b.close, pulse.side)?
                } else {
                    if !obs.closed {
                        self.forming_price.get_or_insert(pulse.side);
                    }
                    self.price.preview(&frame, t, b.close, pulse.side)?
                };
                value = 2. * rank - 1.;
            }
            if let Some(c) = &cfg.confirmation
                && c.warn(self.recent.make_contiguous(), t, &pulse)
            {
                self.confirm = Some(Watch {
                    at: t,
                    quote: b.close,
                    pulse,
                    score: value,
                    reached: 0,
                    choice: 0,
                });
                return Ok(result);
            }
            (pulse, pulse.side, value, false)
        } else {
            return Ok(result);
        };
        let order = Admission {
            observed: None,
            pulse,
            side: d,
            at: t,
            price: b.close,
            mark: b.mark(),
            warning,
            score,
        };
        (result.grade, result.net_bps) = allocation(&bound.sizing, cfg.price.is_some(), &order)?;
        result.score = cfg.price.as_ref().map(|_| score);
        result.rank = pulse.rank;
        result.percentile = pulse.percentile;
        result.warning = warning;
        if result.grade > 0. {
            result.side = Some(if d > 0 { Side::Long } else { Side::Short });
        }
        Ok(result)
    }
}
