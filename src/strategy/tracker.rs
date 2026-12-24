//! One mutable tracker per time series. The immutable plan is shared across clocks.
use super::{
    Library,
    functions::{Bands, Window, ut_trail},
    indicators::Node,
};
use crate::domain::Bar;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tracker {
    previous: Vec<Option<f64>>,
    values: Vec<Option<f64>>,
    // Only nodes that own a rolling window or band allocate state.
    windows: Vec<Window>,
    bands: Vec<Option<Bands>>,
    last_close: Option<f64>,
    pub count: usize,
}

impl Library {
    pub fn tracker(&self) -> Tracker {
        let window_count = self
            .nodes
            .iter()
            .filter(|n| matches!(n, Node::Window(..)))
            .count();
        let band_count = self
            .nodes
            .iter()
            .filter(|n| matches!(n, Node::Qqe(..) | Node::Trend(_)))
            .count();
        Tracker {
            previous: vec![None; self.len()],
            values: vec![None; self.len()],
            windows: vec![Window::default(); window_count],
            bands: vec![None; band_count],
            last_close: None,
            count: 0,
        }
    }
}

impl Tracker {
    pub(crate) fn preview(&self) -> &[Option<f64>] {
        &self.values
    }
    pub fn confirmed(&self) -> &[Option<f64>] {
        &self.previous
    }
    pub fn sample(&mut self, lib: &Library, bar: Bar, commit: bool) -> &[Option<f64>] {
        let prev = &self.previous;
        let v = &mut self.values;
        let mut windows = self.windows.iter_mut();
        let mut bands = self.bands.iter_mut();
        let last = self.last_close;
        let c = bar.close;
        for (i, &node) in lib.nodes.iter().enumerate() {
            use Node::*;
            let result = match node {
                Open => Some(bar.open),
                High => Some(bar.high),
                Low => Some(bar.low),
                Close => Some(c),
                Volume => Some(bar.volume),
                Tr => Some(last.unwrap_or(c).max(bar.high) - last.unwrap_or(c).min(bar.low)),
                Number(n) => Some(f64::from_bits(n)),
                Scalar(op, inputs) => op.apply(&inputs.map(|j| v[j])),
                Window(op, x, n) => windows.next().unwrap().step(op, n, v[x], commit),
                Trail(atr, key) => {
                    v[atr].map(|a| ut_trail(c, last, prev[i], a * f64::from_bits(key)))
                }
                UtSignal(x, confirm) => v[x].map(|trail| {
                    let side = match last.zip(prev[x]) {
                        Some((p, t)) if p <= t && c > trail => 1.,
                        Some((p, t)) if p >= t && c < trail => -1.,
                        _ => 0.,
                    };
                    if !confirm || side * (c - bar.open) > 0. {
                        side
                    } else {
                        0.
                    }
                }),
                Cross(x, y, up) => {
                    prev[x]
                        .zip(prev[y])
                        .zip(v[x].zip(v[y]))
                        .map(|((a, b), (x, y))| {
                            (if up { a <= b && x > y } else { a >= b && x < y }) as u8 as f64
                        })
                }
                Rsi(x, y) => v[x].zip(v[y]).map(|(up, down)| {
                    if down > 0. {
                        100. - 100. / (1. + up / down)
                    } else if up > 0. {
                        100.
                    } else {
                        50.
                    }
                }),
                Seed(x, rate) => {
                    v[x].map(|x| prev[i].map_or(x, |p| p + f64::from_bits(rate) * (x - p)))
                }
                Normalize(x, lo, hi) => v[x].zip(v[lo]).zip(v[hi]).map(|((x, l), h)| {
                    if h > l {
                        100. * (x - l) / (h - l)
                    } else {
                        prev[i].unwrap_or(0.)
                    }
                }),
                Turn(x, lo, hi) => v[x].zip(prev[x]).map(|(x, p)| {
                    if x < f64::from_bits(lo) && x > p {
                        1.
                    } else if x > f64::from_bits(hi) && x < p {
                        -1.
                    } else {
                        0.
                    }
                }),
                Trend(_) | Qqe(..) => {
                    let state = bands.next().unwrap();
                    let next = match node {
                        Trend(w) => v[w].map(|width| Bands::supertrend(*state, bar, width)),
                        Qqe(x, w) => v[x]
                            .zip(v[w])
                            .filter(|(_, width)| *width >= 0.)
                            .map(|(x, width)| Bands::qqe(*state, x, width)),
                        _ => unreachable!(),
                    };
                    if commit {
                        *state = next.map(|(_, b)| b);
                    }
                    next.map(|(val, _)| val)
                }
            };
            v[i] = result.filter(|x| x.is_finite());
        }
        if commit {
            self.last_close = Some(c);
            self.count += 1;
            std::mem::swap(&mut self.previous, &mut self.values);
            &self.previous
        } else {
            &self.values
        }
    }
}
