//! Closed-window, price-only staged signals. The same state is checkpointed
//! during a replay and during execution. No model inference or shadow book.
mod protection;
#[cfg(test)]
mod tests;
pub(super) use protection::Mark;
pub use protection::{Intent, Protection};

use crate::{
    config::Job,
    domain::{Bar, Side},
    strategy::{Adaptive, Addition, DirectionFilter},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Clock {
    closed: VecDeque<Bar>,
    main: Option<Bar>,
    five: Option<Bar>,
    pairs: VecDeque<[f64; 2]>,
    spreads: VecDeque<f64>,
    waiting: Option<Pending>,
    invalid: bool,
    #[serde(skip)]
    pub(super) preview_elapsed: Option<u32>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Pending {
    at: i64,
    side: Side,
    initial: Side,
    price: f64,
    atr: f64,
    alert: bool,
    rank: f64,
    percentile: Option<f64>,
    confirmation: Option<(i64, f64)>,
}

#[derive(Default, Clone, Copy, Serialize)]
pub(super) struct Decision {
    pub side: Option<Side>,
    original: Option<Side>,
    pub intent: Option<Intent>,
    pub trend: f64,
    pub atr: f64,
    pub waiting: Option<&'static str>,
    relative: f64,
    edge: f64,
    rank: f64,
    percentile: Option<f64>,
    pulse_at: i64,
    alert: bool,
    confirmed: bool,
}

fn add_bar(slot: &mut Option<Bar>, b: Bar, step: i64, period: i64) {
    if (b.ts - step) % period == 0 {
        *slot = Some(b);
    } else if let Some(p) = slot {
        p.extend(b);
    }
}
fn push<T>(items: &mut VecDeque<T>, value: T, n: usize) {
    if items.len() == n {
        items.pop_front();
    }
    items.push_back(value);
}

impl Clock {
    pub(super) fn discard_pending(&mut self) {
        self.waiting = None;
    }
    pub fn new(job: &Job) -> Option<Box<Self>> {
        let cfg = job.strategy.stages.adaptive.as_ref()?;
        let mut clock = Box::<Self>::default();
        for &b in &job.data.warmup_5m {
            if clock.observe(job, cfg, b, 300, None).is_err() {
                clock.invalid = true;
                break;
            }
        }
        Some(clock)
    }

    // The trend/ATR and four-hour relative move use previous closed bars.
    // A simultaneous spot close becomes visible precisely on the hour.
    pub fn observe(
        &mut self,
        job: &Job,
        cfg: &Adaptive,
        b: Bar,
        step: u32,
        raw: Option<Side>,
    ) -> Result<Decision> {
        ensure!(!self.invalid, "分仓预热期参照行情不完整");
        let period = i64::from(job.strategy.period_secs);
        add_bar(&mut self.main, b, i64::from(step), period);
        add_bar(&mut self.five, b, i64::from(step), 300);
        let links_ready = !cfg.linked() || self.pairs.len() == 49;
        let mut relative = 0.;
        if self.pairs.len() == 49 {
            let [a, x] = self.pairs[0];
            let [z, y] = self.pairs[48];
            relative = (z / a - 1.) - (y / x - 1.);
        }
        if step > 0 && cfg.linked() && b.ts % 300 == 0 {
            let data = &job.data.cross;
            let idx = data
                .binary_search_by_key(&b.ts, |v| v.ts)
                .ok()
                .with_context(|| format!("缺少 {} 同步参照行情", b.ts))?;
            let other = data[idx];
            push(&mut self.pairs, [b.close, other.reference], 49);
            if cfg.filter == DirectionFilter::Basis && b.ts % 3600 == 0 {
                let [spot, peer] = other.spot.context("缺少同期现货小时收盘价")?;
                push(
                    &mut self.spreads,
                    (b.close / spot - 1.) - (other.reference / peer - 1.),
                    96,
                );
            }
        }
        let mut view = Decision {
            relative,
            side: raw,
            original: raw,
            pulse_at: b.ts,
            ..Default::default()
        };
        if self.closed.len() == 15
            && links_ready
            && (cfg.filter != DirectionFilter::Basis || self.spreads.len() == 96)
        {
            let bars = &self.closed;
            let atr = bars
                .iter()
                .zip(bars.iter().skip(1))
                .map(|(prev, cur)| cur.high.max(prev.close) - cur.low.min(prev.close))
                .sum::<f64>()
                / 14.;
            if atr > 0. {
                let px = b.close;
                let trend = (px - bars[10].close) / atr;
                let speed = (px - bars[13].close) / atr;
                let follow = (px - bars[14].close) / atr;
                view.atr = atr;
                view.trend = (0.45 * trend + 0.45 * speed + 0.1 * follow).tanh();
                view.edge = (0.5 * trend + 0.5 * relative * px / atr).tanh();
                if let Some(side) = raw {
                    view.rank = (1. + side.sign() * view.trend) / 2.;
                    if cfg.filter == DirectionFilter::Basis {
                        let last = self.spreads.back().context("缺少可见的基差样本")?;
                        let n = self
                            .spreads
                            .iter()
                            .filter(|&&v| side.sign() * v <= side.sign() * last)
                            .count();
                        view.percentile = Some(n as f64 / self.spreads.len() as f64);
                    }
                    if cfg.filter != DirectionFilter::Raw && view.rank < cfg.flip
                        || view
                            .percentile
                            .is_some_and(|p| p >= cfg.percentile && view.rank < cfg.basis_flip)
                    {
                        view.side = Some(side.other());
                    }
                }
                let high = bars
                    .iter()
                    .skip(3)
                    .map(|x| x.high)
                    .fold(f64::NEG_INFINITY, f64::max);
                let low = bars
                    .iter()
                    .skip(3)
                    .map(|x| x.low)
                    .fold(f64::INFINITY, f64::min);
                let candle = if job.strategy.scores.is_some() {
                    self.five
                } else {
                    self.main
                }
                .unwrap_or(b);
                view.alert = candle.high - candle.low > 2. * atr
                    || if view.side == Some(Side::Long) {
                        candle.high > high && px < high
                    } else {
                        candle.low < low && px > low
                    };
            }
        }
        if step > 0
            && b.ts % period == 0
            && let Some(done) = self.main.take()
        {
            push(&mut self.closed, done, 15);
        }
        Ok(view)
    }

    pub fn decide(
        &mut self,
        job: &Job,
        b: Bar,
        raw: Option<Side>,
        free: [bool; 2],
        permitted: bool,
    ) -> Result<Decision> {
        let cfg = job
            .strategy
            .stages
            .adaptive
            .as_ref()
            .context("缺少分仓规则")?;
        let mut v = if let Some(elapsed) = self.preview_elapsed.take() {
            let (main, five) = (self.main, self.five);
            let result = self.observe(job, cfg, b, elapsed, raw);
            self.main = main;
            self.five = five;
            result?
        } else {
            self.observe(job, cfg, b, job.data.interval_secs, raw)?
        };
        let hedge = job.strategy.hedge;
        let available = if hedge {
            // A pulse for a held side must not consume a confirmation
            // still in progress for the other side.
            v.side = v.side.filter(|s| free[s.index()]);
            free[0] || free[1]
        } else {
            free[0] && free[1]
        };
        if !permitted || !available || v.atr == 0. {
            self.waiting = None;
            if v.atr == 0. {
                v.side = None;
            }
            return Ok(v);
        }
        let period = i64::from(job.strategy.period_secs);
        let mut same = true;
        let mut sig = if let Some(side) = v.side {
            self.waiting = None;
            let d = side.sign();
            let sig = Pending {
                at: b.ts,
                side,
                initial: raw.unwrap_or(side),
                price: b.close,
                atr: v.atr,
                alert: v.alert,
                rank: v.rank,
                percentile: v.percentile,
                confirmation: None,
            };
            if cfg.pullback
                && (d * v.relative < 0.
                    || d * v.trend < 0.
                    || v.atr / b.close * 100. >= cfg.relative_vol && d * v.edge < 0.4)
            {
                self.waiting = Some(sig);
                v.waiting = Some("等待联动回踩 0.25 ATR");
                return Ok(v);
            }
            sig
        } else if let Some(mut sig) = self.waiting.take() {
            if let Some((since, base)) = sig.confirmation {
                if b.ts - since > i64::from(cfg.confirm) {
                    return Ok(v);
                }
                if (b.close - base).abs() < 0.25 * sig.atr {
                    self.waiting = Some(sig);
                    return Ok(v);
                }
                let direction = if b.close > base {
                    Side::Long
                } else {
                    Side::Short
                };
                same = sig.side == direction;
                sig.side = direction;
                v.confirmed = true;
            } else {
                if b.ts - sig.at >= period {
                    return Ok(v);
                }
                if sig.side.sign() * (sig.price - b.close) < 0.25 * sig.atr {
                    self.waiting = Some(sig);
                    return Ok(v);
                }
                sig.alert |= v.alert;
            }
            sig
        } else {
            return Ok(v);
        };
        if hedge && !free[sig.side.index()] {
            v.side = None;
            return Ok(v);
        }
        v.side = Some(sig.side);
        v.pulse_at = sig.at;
        v.original = Some(sig.initial);
        v.rank = sig.rank;
        v.percentile = sig.percentile;
        v.atr = sig.atr;
        v.alert = sig.alert;
        if sig.alert && cfg.confirm > 0 && !v.confirmed {
            sig.confirmation = Some((b.ts, b.close));
            self.waiting = Some(sig);
            v.waiting = Some("等待宽幅或假突破确认");
            return Ok(v);
        }
        let goal = cfg
            .harvest
            .filter(|_| v.confirmed)
            .map(|bps| bps[usize::from(!same)] / 100.);
        v.intent = Some(v.allocate(cfg, sig.side, b.close, goal));
        Ok(v)
    }
}

impl Decision {
    pub fn allocate(self, cfg: &Adaptive, side: Side, px: f64, goal: Option<f64>) -> Intent {
        let low = self.atr / px * 100. < cfg.relative_vol;
        let strength = side.sign() * self.edge;
        let weak = strength < -0.6;
        let reduced = cfg.scale && strength <= 0.6 && (self.alert || low || weak);
        let reserve = match cfg.addition {
            Addition::Pilot => false,
            Addition::Standard => true,
            Addition::LowVol => !(low && reduced),
            Addition::FullSize => !reduced,
            Addition::AlertScore => !(reduced && (self.alert || weak)),
        };
        Intent {
            atr: self.atr,
            price: px,
            goal,
            reserve,
            reduced,
        }
    }
}
