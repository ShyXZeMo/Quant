//! Feature clock. Only whole, consecutive, closed candles advance the filters.
//! The current quote can affect an impulse, never the committed candle state.
use crate::domain::Bar;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Mean(Option<f64>);
impl Mean {
    fn update(&mut self, x: f64, alpha: f64) -> f64 {
        let next = self.0.map_or(x, |v| (1. - alpha) * v + alpha * x);
        self.0 = Some(next);
        next
    }
    fn ema(&mut self, x: f64, span: f64) -> f64 {
        self.update(x, 2. / (span + 1.))
    }
    fn smooth(&mut self, x: f64) -> f64 {
        self.update(x, 1. / 14.)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    pub ts: i64,
    pub close: f64,
    pub atr: f64,
    pub bias: f64,
    pub momentum: f64,
    pub change: f64,
    pub location: f64,
    pub distance: f64,
    pub histogram: f64,
    pub activity: f64,
    pub growth: f64,
    pub adx: f64,
    pub low: f64,
    pub high: f64,
    pub dmi: f64,
    pub channel: f64,
    directional_atr: f64,
    oscillators: [f64; 7],
    context: [f64; 4],
}

impl Frame {
    pub fn directional_atr(&self) -> f64 {
        self.directional_atr
    }

    pub fn vector(&self, ts: i64, quote: f64, direction: f64) -> [f64; 20] {
        let [a, b, c, d, e, f, g] = self.oscillators.map(|x| x * direction);
        let [level, ratio, volume, width] = self.context;
        let jump = direction * (quote - self.close) / self.directional_atr;
        let angle = ts as f64 / 86400. * std::f64::consts::TAU;
        [
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            level,
            ratio,
            volume,
            width,
            jump,
            direction,
            angle.cos(),
            angle.sin(),
            a * volume,
            d * ratio,
            jump * volume,
            jump * f,
            a * e,
        ]
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    bars: VecDeque<Bar>,
    ranges: VecDeque<f64>,
    atr: Mean,
    long_atr: Mean,
    delta: Mean,
    absolute: Mean,
    slow: Mean,
    slow_abs: Mean,
    ema: [Mean; 5],
    hourly: [Mean; 2],
    signal: Mean,
    up: Mean,
    down: Mean,
    adx: Mean,
    pub last: Option<Frame>,
}

fn sign(x: f64) -> f64 {
    if x == 0. { 0. } else { x.signum() }
}

impl History {
    pub fn push(&mut self, bar: Bar, period: i64) -> Option<Frame> {
        self.update(bar, period, true)
    }

    fn update(&mut self, bar: Bar, period: i64, reset: bool) -> Option<Frame> {
        if reset && self.bars.back().is_some_and(|p| p.ts + period != bar.ts) {
            *self = Self::default();
        }
        let prev = self.bars.back().copied();
        let h = bar.high;
        let l = bar.low;
        let c = bar.close;
        let v = bar.volume;
        let ts = bar.ts;
        let up = prev.map_or(0., |p| h - p.high);
        let down = prev.map_or(0., |p| p.low - l);
        let plus = self.up.smooth(if up > down && up > 0. { up } else { 0. });
        let minus = self
            .down
            .smooth(if down > up && down > 0. { down } else { 0. });
        let dmi = (plus - minus) / (plus + minus + 1e-12);
        let adx = 100. * self.adx.smooth(dmi.abs());
        let [fast, slow, long, short, base] =
            std::array::from_fn(|i| self.ema[i].ema(c, [12., 48., 192., 26., 20.][i]));
        let line = fast - short;
        let hist = line - self.signal.ema(line, 9.);
        if ts % (period * 4) == 0
            && self
                .bars
                .iter()
                .rev()
                .nth(2)
                .is_some_and(|p| p.ts == ts - 3 * period)
        {
            self.hourly[0].ema(c, 12.);
            self.hourly[1].ema(c, 36.);
        }
        self.bars.push_back(bar);
        if self.bars.len() > 21 {
            self.bars.pop_front();
        }
        let prev = prev?;
        let tr = h.max(prev.close) - l.min(prev.close);
        let delta = c - prev.close;
        let atr = self.atr.smooth(tr);
        let ratio = atr / (self.long_atr.update(tr, 1. / 96.) + 1e-12);
        let rsi = self.delta.smooth(delta) / (self.absolute.smooth(delta.abs()) + 1e-12);
        let slow_rsi = self.slow.update(delta, 1. / 56.)
            / (self.slow_abs.update(delta.abs(), 1. / 56.) + 1e-12);
        self.ranges.push_back(atr);
        if self.ranges.len() > 96 {
            self.ranges.pop_front();
        }
        if self.ranges.len() != 96 || atr <= 0. {
            self.last = None;
            return None;
        }
        let mut med = [0.; 96];
        for (to, x) in med.iter_mut().zip(&self.ranges) {
            *to = *x;
        }
        med.select_nth_unstable_by(48, f64::total_cmp);
        let median = 0.5 * (med[48] + med[..48].iter().copied().fold(0., f64::max));
        let mut high = f64::NEG_INFINITY;
        let mut low = f64::INFINITY;
        let mut top = high;
        let mut bottom = low;
        let (mut before, mut amount, mut flow, mut recent) = (0., 0., 0., 0.);
        for (i, k) in self.bars.iter().enumerate() {
            if i < 20 {
                before += k.volume;
            }
            if i > 0 {
                high = high.max(k.high);
                low = low.min(k.low);
                amount += k.volume;
            }
            if (8..20).contains(&i) {
                top = top.max(k.high);
                bottom = bottom.min(k.low);
            }
            if i >= 9 {
                flow += k.volume * (2. * k.close - k.high - k.low) / (k.high - k.low + 1e-8);
                recent += k.volume;
            }
        }
        let htf = self.hourly[0].0? - self.hourly[1].0?;
        let frame = Frame {
            ts,
            close: c,
            atr,
            bias: sign(hist) + sign(dmi) + sign(htf),
            momentum: delta / atr,
            change: (c - self.bars[16].close) / atr,
            location: (2. * c - h - l) / (h - l + 1e-9),
            distance: (c - base) / atr,
            histogram: hist / atr,
            activity: (v / (before / 20.).max(1e-10)).min(20.).ln_1p(),
            growth: atr / median.max(1e-12),
            adx,
            low: bottom,
            high: top,
            dmi,
            channel: (2. * c - top - bottom) / (top - bottom + 1e-9),
            directional_atr: atr,
            oscillators: [
                rsi,
                slow_rsi,
                flow / (1. + recent),
                (fast - slow) / atr,
                (slow - long) / atr,
                (2. * c - high - low) / (high - low + 1e-8),
                delta / atr,
            ],
            context: [
                100. * atr / c,
                ratio,
                ((1. + v) / (1. + amount / 20.)).ln(),
                (high - low) / atr,
            ],
        };
        self.last = Some(frame);
        self.last
    }
}

/// Risk estimates describe consecutive observations. The training features
/// require consecutive *time slots*. Restart the latter at a missing candle,
/// without changing the long-running risk bands of the original series.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FeatureClock {
    risk: History,
    contiguous: Option<History>,
    pub last: Option<Frame>,
}
impl FeatureClock {
    pub fn push(&mut self, bar: Bar, period: i64) {
        if self
            .risk
            .bars
            .back()
            .is_some_and(|v| v.ts + period != bar.ts)
        {
            self.contiguous = Some(History::default());
        }
        self.last = self.risk.update(bar, period, false);
        if let Some(clock) = &mut self.contiguous {
            let features = clock.push(bar, period);
            if let Some(f) = &mut self.last {
                if let Some(other) = features {
                    f.directional_atr = other.atr;
                    f.oscillators = other.oscillators;
                    f.context = other.context;
                } else {
                    f.directional_atr = 0.;
                }
            }
        }
    }
}
