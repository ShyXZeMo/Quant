//! Cross-market features. Never backfill a missing close with a future one.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Relative {
    pub spread: f64,
    pub reference_return: f64,
    pub relative_return: f64,
}

pub struct Cross<'a> {
    pub primary: &'a [[f64; 2]],
    pub reference: &'a [[f64; 2]],
    pub spot: &'a [[f64; 2]],
    pub reference_spot: &'a [[f64; 2]],
}

fn lookback(series: &[[f64; 2]], t: i64, count: usize) -> Option<(f64, f64)> {
    let end = series.partition_point(|r| r[0] <= t as f64);
    let begin = end.checked_sub(count + 1)?;
    let x = series[begin];
    let y = series[end - 1];
    (x[0] == (t - 300 * count as i64) as f64 && y[0] == t as f64 && x[1] > 0. && y[1] > 0.)
        .then_some((x[1], y[1]))
}
impl Cross<'_> {
    pub fn at(&self, ts: i64) -> Option<Relative> {
        let latest = ts / 300 * 300;
        let hour = ts / 3600 * 3600;
        let change = |market, n| lookback(market, latest, n).map(|(a, b)| (b / a).ln());
        let basis =
            |market, spot| Some(lookback(market, hour, 11)?.1 / lookback(spot, hour, 0)?.1 - 1.);
        Some(Relative {
            spread: if self.spot.is_empty() && self.reference_spot.is_empty() {
                0.
            } else {
                basis(self.primary, self.spot)? - basis(self.reference, self.reference_spot)?
            },
            reference_return: change(self.reference, 12)?,
            relative_return: change(self.primary, 48)? - change(self.reference, 48)?,
        })
    }
}
