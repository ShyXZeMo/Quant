//! Incremental inputs for multi-timeframe setup conditions. Only completed
//! bars advance the EMA, Wilder statistics, KDJ, STC and Bollinger history.
use crate::{
    domain::{Bar, Side},
    strategy::{State, Var},
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Cycle {
    values: VecDeque<f64>,
    normalized: f64,
    smooth: Option<f64>,
}
impl Cycle {
    fn push(&mut self, value: f64) -> Option<f64> {
        if self.values.len() == 80 {
            self.values.pop_front();
        }
        self.values.push_back(value);
        if self.values.len() < 80 {
            return None;
        }
        let low = self.values.iter().copied().reduce(f64::min)?;
        let high = self.values.iter().copied().reduce(f64::max)?;
        if high > low {
            self.normalized = 100. * (value - low) / (high - low);
        }
        let next = self
            .smooth
            .map_or(self.normalized, |old| (old + self.normalized) * 0.5);
        self.smooth = Some(next);
        Some(next)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Frame {
    pending: Option<Bar>,
    pub bars: VecDeque<Bar>,
    ema: f64,
    pub atr: f64,
    up: f64,
    down: f64,
    adx: f64,
    pos: f64,
    neg: f64,
    rsi: f64,
    prev_rsi: f64,
    fast: f64,
    slow: f64,
    stc: [Cycle; 2],
    prior_stc: f64,
    k: f64,
    d: f64,
    prior_k: f64,
    ema9: f64,
    previous_ema9: f64,
    widths: VecDeque<(f64, f64, f64)>,
}

impl Frame {
    pub fn update(&mut self, b: Bar, native: i64, period: i64, ema: u32, limit: usize) {
        if (b.ts - native) % period == 0 {
            self.pending = Some(b)
        } else if let Some(part) = &mut self.pending {
            part.extend(b);
        }
        if b.ts % period != 0 {
            return;
        }
        let Some(b) = self.pending.take() else { return };
        let prev = self.bars.back().copied().unwrap_or(b);
        if self.bars.is_empty() {
            self.ema = b.close;
            self.ema9 = b.close;
            self.fast = b.close;
            self.slow = b.close;
            self.k = 50.;
            self.d = 50.;
        }
        if self.bars.len() >= limit {
            self.bars.pop_front();
        }
        self.bars.push_back(b);
        if period == 60 {
            return;
        }
        let wilder = |a: f64, x: f64| (a * 13. + x) / 14.;
        let (u, d) = (b.high - prev.high, prev.low - b.low);
        self.atr = wilder(self.atr, b.high.max(prev.close) - b.low.min(prev.close));
        self.up = wilder(self.up, if u > d { u.max(0.) } else { 0. });
        self.down = wilder(self.down, if d > u { d.max(0.) } else { 0. });
        self.adx = wilder(
            self.adx,
            100. * (self.up - self.down).abs() / (self.up + self.down + 1e-10),
        );
        self.pos = wilder(self.pos, (b.close - prev.close).max(0.));
        self.neg = wilder(self.neg, (prev.close - b.close).max(0.));
        self.prev_rsi = self.rsi;
        self.rsi = 100. * self.pos / (self.pos + self.neg + 1e-10);
        self.ema += (b.close - self.ema) * 2. / (ema + 1) as f64;
        if period == 300 {
            self.previous_ema9 = self.ema9;
            self.ema9 += (b.close - self.ema9) / 5.;
            self.fast += (b.close - self.fast) / 14.;
            self.slow += (b.close - self.slow) * 2. / 51.;
            self.prior_stc = self.stc[1].smooth.unwrap_or_default();
            if let Some(stage) = self.stc[0].push(self.fast - self.slow) {
                self.stc[1].push(stage);
            }
            if self.bars.len() >= 9 {
                let (low, high) = self.extremes(9);
                self.prior_k = self.k;
                self.k = (2. * self.k + 100. * (b.close - low) / (high - low).max(0.001)) / 3.;
                self.d = (2. * self.d + self.k) / 3.;
            }
        }
        if self.bars.len() >= 20 && limit > 21 {
            let closes = self.bars.iter().rev().take(20).map(|bar| bar.close);
            let mid = closes.clone().sum::<f64>() / 20.;
            let width = 2. * (closes.map(|v| (v - mid).powi(2)).sum::<f64>() / 20.).sqrt();
            if self.widths.len() == 82 {
                self.widths.pop_front();
            }
            self.widths.push_back((width / mid, mid, width));
        }
    }

    fn extremes(&self, len: usize) -> (f64, f64) {
        self.bars
            .iter()
            .rev()
            .take(len)
            .fold((f64::INFINITY, 0.), |(lo, hi), b| {
                (lo.min(b.low), hi.max(b.high))
            })
    }
    fn vol_ratio(&self) -> f64 {
        let past = self
            .bars
            .iter()
            .rev()
            .skip(1)
            .take(20)
            .map(|b| b.volume)
            .sum::<f64>();
        self.bars
            .back()
            .map_or(0., |b| 20. * b.volume / past.max(1.))
    }
    fn burst(&self, s: f64) -> bool {
        if self.widths.len() < 82 || self.vol_ratio() < 1.5 {
            return false;
        }
        let n = self.bars.len();
        let (width, mid, edge) = self.widths[81];
        let (last, prior, prev_edge) = self.widths[80];
        width > last
            && s * (self.bars[n - 1].close - mid) > edge
            && s * (self.bars[n - 2].close - prior) <= prev_edge
            && self.widths.iter().take(80).filter(|v| v.0 >= last).count() >= 56
    }
    fn votes(&self, s: f64) -> f64 {
        let positive = [
            s * (self.rsi - self.prev_rsi) > 0. && s * (self.rsi - 50.) < 15.,
            s * (self.k - self.d) > 0. && s * (self.k - self.prior_k) > 0.,
            s * (self.stc[1].smooth.unwrap_or_default() - self.prior_stc) > 0.,
        ];
        positive.into_iter().filter(|v| *v).count() as f64
    }

    pub fn inputs(
        &self,
        main: &Self,
        hour: &Self,
        four: &Self,
        pulse: Option<(Side, i64)>,
        lookback: u32,
    ) -> Option<(Side, State)> {
        if self.bars.len() < 21 || main.bars.len() < 21 || main.atr <= 0. {
            return None;
        }
        let b = self.bars.back()?;
        let prev = self.bars.get(self.bars.len() - 2)?;
        let side = if b.close > b.open {
            Side::Long
        } else if b.close < b.open {
            Side::Short
        } else {
            return None;
        };
        let s = side.sign();
        let firm = s * (b.close - prev.close) > 0.
            && s * (b.close - self.ema9) > 0.
            && (s * (prev.close - self.previous_ema9) <= 0.
                || s * (b.close - if s > 0. { prev.high } else { prev.low }) > 0.);
        let aligned = s * (hour.bars.back()?.close - hour.ema) > 0.
            && s * (four.bars.back()?.close - four.ema) > 0.;
        let (lo, hi) = main.extremes(20);
        let price = main.bars.back()?.close;
        let room = if s > 0. { hi - b.close } else { b.close - lo } / main.atr;
        let bias = s * (main.rsi - 50.);
        let dist = s * (price - main.ema) / main.atr;
        let recent = pulse.is_some_and(|(p, at)| {
            p == side && (0..i64::from(lookback) * 60).contains(&(b.ts - 300 - at))
        });
        let mut state = State::default();
        for (v, n) in [
            (Var::Firm, firm),
            (Var::Aligned, aligned),
            (Var::Recent, recent),
            (Var::Burst, main.burst(s)),
            (Var::Pullback, dist > -2.5 && dist < 0. && bias < 0.),
        ] {
            state.set(v, f64::from(n));
        }
        for (v, n) in [
            (Var::Side, s),
            (Var::AtrPct, 100. * main.atr / price),
            (Var::Adx, hour.adx),
            (Var::VolRatio, self.vol_ratio()),
            (Var::Room, room),
            (Var::RsiBias, bias),
            (Var::Votes, self.votes(s)),
        ] {
            state.set(v, n);
        }
        Some((side, state))
    }
}
