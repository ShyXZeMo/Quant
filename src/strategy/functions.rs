//! Stateful kernels. A preview computes the next sample without mutating the window.
use crate::domain::Bar;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub(super) enum Rolling {
    Sum,
    MeanDeviation,
    Sma,
    Ema,
    Rma,
    Wma,
    Std,
    High,
    Low,
    Lag,
}

impl Rolling {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "SUM" => Self::Sum,
            "AVEDEV" => Self::MeanDeviation,
            "SMA" => Self::Sma,
            "EMA" => Self::Ema,
            "RMA" => Self::Rma,
            "WMA" => Self::Wma,
            "STD" => Self::Std,
            "LLV" => Self::Low,
            "HHV" => Self::High,
            "REF" => Self::Lag,
            _ => return None,
        })
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(super) struct Window {
    count: u64,
    samples: VecDeque<Option<f64>>,
    extrema: VecDeque<(u64, f64)>,
    average: Option<f64>,
    origin: f64,
    sum: f64,
    sum2: f64,
    weighted: f64,
}

impl Window {
    pub fn step(&mut self, op: Rolling, n: usize, x: Option<f64>, commit: bool) -> Option<f64> {
        use Rolling::*;
        if op == Lag {
            if n == 0 {
                return x;
            }
            let result = if self.samples.len() == n {
                self.samples[0]
            } else {
                None
            };
            if commit {
                if self.samples.len() == n {
                    self.samples.pop_front();
                }
                self.samples.push_back(x);
            }
            return result;
        }
        let Some(x) = x else {
            if commit {
                *self = Self::default();
            }
            return None;
        };
        let count = self.count + 1;
        if commit {
            self.count = count;
        }
        let size = n as f64;
        let ready = count >= n as u64;
        match op {
            Ema | Rma => {
                let next = match self.average {
                    None => {
                        let s = self.sum + x;
                        if commit {
                            self.sum = s;
                        }
                        if !ready {
                            return None;
                        }
                        s / size
                    }
                    Some(a) if op == Rma => (a * (size - 1.) + x) / size,
                    Some(a) => a + (x - a) * 2. / (size + 1.),
                };
                if commit {
                    self.average = Some(next);
                }
                Some(next)
            }
            High | Low => {
                let better = |a: f64, b: f64| if op == High { a >= b } else { a <= b };
                let expired = self
                    .extrema
                    .front()
                    .is_some_and(|(k, _)| *k + n as u64 <= count);
                let result = self
                    .extrema
                    .get(usize::from(expired))
                    .map_or(x, |&(_, y)| if better(y, x) { y } else { x });
                if commit {
                    if expired {
                        self.extrema.pop_front();
                    }
                    while self.extrema.back().is_some_and(|&(_, y)| better(x, y)) {
                        self.extrema.pop_back();
                    }
                    self.extrema.push_back((count, x));
                }
                ready.then_some(result)
            }
            Sum | MeanDeviation | Sma | Wma | Std => {
                let full = self.samples.len() == n;
                let origin = if count == 1 { x } else { self.origin };
                let old = if full { self.samples[0]? - origin } else { 0. };
                let diff = x - origin;
                let mut sum = self.sum - old + diff;
                let mut sum2 = self.sum2 - old * old + diff * diff;
                let mut weighted = self.weighted - if full { self.sum } else { 0. }
                    + diff * (n.min(count as usize) as f64);
                // Periodic translation keeps variance accurate on large price baselines.
                let result = match op {
                    Sum => origin * size + sum,
                    MeanDeviation if ready => {
                        let mean = origin + sum / size;
                        let old = self
                            .samples
                            .iter()
                            .skip(usize::from(full))
                            .flatten()
                            .map(|v| (v - mean).abs())
                            .sum::<f64>();
                        (old + (x - mean).abs()) / size
                    }
                    MeanDeviation => 0.,
                    Sma => origin + sum / size,
                    Wma => origin + weighted / (size * (size + 1.) / 2.),
                    _ => (sum2 / size - (sum / size).powi(2)).max(0.).sqrt(),
                };
                let mut base = origin;
                if commit {
                    if full {
                        self.samples.pop_front();
                    }
                    self.samples.push_back(Some(x));
                    if count.is_multiple_of(n as u64) {
                        base = self.samples[0]?;
                        sum = 0.;
                        sum2 = 0.;
                        weighted = 0.;
                        for (i, item) in self.samples.iter().enumerate() {
                            let v = (*item)? - base;
                            sum += v;
                            sum2 += v * v;
                            weighted += (i + 1) as f64 * v;
                        }
                    }
                    self.origin = base;
                    self.sum = sum;
                    self.sum2 = sum2;
                    self.weighted = weighted;
                }
                ready.then_some(result)
            }
            Lag => unreachable!(),
        }
    }
}

pub(super) fn ut_trail(c: f64, previous: Option<f64>, old: Option<f64>, loss: f64) -> f64 {
    let prev = previous.unwrap_or(c);
    let stop = old.unwrap_or(0.);
    if c > stop && prev > stop {
        stop.max(c - loss)
    } else if c < stop && prev < stop {
        stop.min(c + loss)
    } else if c > stop {
        c - loss
    } else {
        c + loss
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct Bands {
    last: f64,
    floor: f64,
    ceiling: f64,
    direction: i8,
    older: Option<(f64, f64)>,
}

impl Bands {
    /// Wilder ATR with bands clamped before testing the current close.
    /// STDIR is retained below with its original prior-band convention.
    pub(super) fn supertrend_close(prev: Option<Self>, bar: Bar, width: f64) -> Self {
        let mid = (bar.high + bar.low) / 2.;
        let (mut floor, mut ceiling) = (mid - width, mid + width);
        let mut direction = -1;
        if let Some(p) = prev {
            if p.last >= p.floor {
                floor = floor.max(p.floor)
            }
            if p.last <= p.ceiling {
                ceiling = ceiling.min(p.ceiling)
            }
            direction = match p.direction {
                -1 if bar.close > ceiling => 1,
                1 if bar.close < floor => -1,
                s => s,
            };
        }
        Self {
            last: bar.close,
            floor,
            ceiling,
            direction,
            older: None,
        }
    }
    pub(super) fn active(self) -> f64 {
        if self.direction > 0 {
            self.floor
        } else {
            self.ceiling
        }
    }
    pub(super) fn side(self) -> f64 {
        f64::from(self.direction)
    }

    pub fn supertrend(prev: Option<Self>, bar: Bar, width: f64) -> (f64, Self) {
        let mid = (bar.high + bar.low) / 2.;
        let (mut floor, mut ceiling) = (mid - width, mid + width);
        let mut direction = 1;
        if let Some(p) = prev {
            if p.last > p.floor {
                floor = floor.max(p.floor);
            }
            if p.last < p.ceiling {
                ceiling = ceiling.min(p.ceiling);
            }
            direction = if p.direction == 1 && bar.close < p.floor {
                -1
            } else if p.direction == -1 && bar.close > p.ceiling {
                1
            } else {
                p.direction
            };
        }
        (
            direction as f64,
            Self {
                last: bar.close,
                floor,
                ceiling,
                direction,
                older: None,
            },
        )
    }

    pub fn qqe(prev: Option<Self>, x: f64, width: f64) -> (f64, Self) {
        let (mut floor, mut ceiling) = (x - width, x + width);
        let mut direction = 0;
        if let Some(p) = prev {
            direction = p.direction;
            if x.min(p.last) > p.floor {
                floor = floor.max(p.floor);
            }
            if x.max(p.last) < p.ceiling {
                ceiling = ceiling.min(p.ceiling);
            }
            if let Some((lo, hi)) = p.older {
                if (x > p.ceiling && p.last <= hi) || (x < p.ceiling && p.last >= hi) {
                    direction = 1;
                } else if (x < p.floor && p.last >= lo) || (x > p.floor && p.last <= lo) {
                    direction = -1;
                }
            }
        }
        (
            if direction == 1 { floor } else { ceiling },
            Self {
                last: x,
                floor,
                ceiling,
                direction,
                older: prev.map(|p| (p.floor, p.ceiling)),
            },
        )
    }
}
