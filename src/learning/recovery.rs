//! Competing outcomes. Checkpoints from one position share a total weight of one.
//! Features are known at the checkpoint, the target only after the position closes.
use super::{
    Fit, Frame, Status,
    linear::{Example, Regression},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub at: f64,
    pub end: f64,
    pub group: i64,
    pub failed: bool,
    pub inputs: Vec<f64>,
}
impl Outcome {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.inputs.len() == 41
                && self.inputs.iter().all(|x| x.is_finite())
                && self.at > 0.
                && self.end > self.at
                && self.end.is_finite(),
            "持仓校准样本无效"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recovery {
    pub model: Option<Regression>,
    pub status: Status,
    pub positions: usize,
    first: Option<f64>,
}
impl Recovery {
    /// Caller supplies ordered, immutable seed samples plus newly settled
    /// reference outcomes. Predictions never train on a decision still open.
    pub fn update(&mut self, cfg: &Fit, source: &[Outcome], at: i64) -> Result<()> {
        self.update_with(cfg, source, &[], at)
    }
    pub fn update_with(
        &mut self,
        cfg: &Fit,
        seed: &[Outcome],
        observed: &[Outcome],
        at: i64,
    ) -> Result<()> {
        let (from, cut) = cfg.window.bounds(at)?;
        ensure!(self.status.cutoff <= cut, "不能使用未来持仓的校准结果");
        if self.status.cutoff == cut && self.status.updates > 0 {
            return Ok(());
        }
        let eligible = [seed, observed]
            .into_iter()
            .flat_map(|source| {
                let left = source.partition_point(|r| r.at < from as f64);
                let right = source.partition_point(|r| r.at < cut as f64);
                &source[left..right]
            })
            .filter(|r| r.end < cut as f64);
        let mut counts = BTreeMap::new();
        let mut last = 0.;
        let mut n = 0;
        let mut first = None;
        for r in eligible.clone() {
            first.get_or_insert(r.at);
            *counts.entry(r.group).or_insert(0usize) += 1;
            last = f64::max(last, r.end);
            n += 1;
        }
        self.status.cutoff = cut;
        if self.status.updates > 0
            && self.status.last_matured == last.ceil() as i64
            && self.status.samples == n
            && self.first == first
        {
            return Ok(());
        }
        self.first = first;
        self.status = Status {
            cutoff: cut,
            last_matured: last.ceil() as i64,
            samples: n,
            updates: self.status.updates + 1,
        };
        self.positions = counts.len();
        self.model = if n >= cfg.window.minimum {
            let rows = eligible
                .map(|r| Example {
                    values: &r.inputs,
                    outcome: f64::from(r.failed),
                    weight: 1. / counts[&r.group] as f64,
                })
                .collect::<Vec<_>>();
            Some(Regression::fit(&rows, true, cfg.penalty)?)
        } else {
            None
        };
        Ok(())
    }
    pub fn probability(&self, x: &[f64]) -> Option<f64> {
        (x.len() == 41).then_some(())?;
        Some(self.model.as_ref()?.probability(x))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Path {
    recent: VecDeque<(f64, f64)>,
    high: f64,
    low: f64,
    count: usize,
    below: usize,
    since: Option<f64>,
}
pub struct Exposure {
    pub entry: f64,
    pub side: i8,
    pub stop: f64,
    pub start: f64,
    pub atr: f64,
    pub events: [f64; 4],
}
impl Path {
    pub fn observe(&mut self, t: f64, movement: f64, threshold: f64) {
        self.count += 1;
        self.high = self.high.max(movement);
        self.low = self.low.min(movement);
        if movement < -threshold {
            self.below += 1;
        }
        if movement > -threshold {
            self.since = Some(t);
        }
        while self.recent.get(1).is_some_and(|v| v.0 <= t - 3600.) {
            self.recent.pop_front();
        }
        self.recent.push_back((t, movement));
    }
    pub fn features(&self, p: &Exposure, bar: &Frame) -> Option<Vec<f64>> {
        let &(at, movement) = self.recent.back()?;
        if at <= p.start || bar.ts as f64 > at || p.entry <= 0. || p.atr <= 0. || p.stop == p.entry
        {
            return None;
        }
        let d = f64::from(p.side);
        let risk = 100. * (p.entry - p.stop).abs() / p.entry;
        let draw = -movement;
        let worst = -self.low;
        let rebound = worst - draw;
        let age = ((at - p.start) / 3600.).ln_1p();
        let persist = self.below as f64 / self.count as f64;
        let duration = at - self.since.unwrap_or(p.start);
        let changes = [300., 900., 3600.].map(|s| {
            let i = self
                .recent
                .partition_point(|v| v.0 <= at - s)
                .saturating_sub(1);
            movement - self.recent[i].1
        });
        let vol = 100. * bar.atr / p.entry;
        let fraction = draw / risk;
        let mut x = vec![
            draw,
            draw * draw,
            fraction,
            risk,
            rebound,
            worst,
            self.high,
            age,
            persist,
            (duration / 900.).ln_1p(),
        ];
        x.extend(changes);
        x.extend([
            vol,
            bar.atr / p.atr,
            bar.bias * d,
            bar.momentum * d,
            bar.change * d,
            bar.location * d,
            bar.histogram * d,
            bar.activity,
            bar.growth,
            bar.adx,
            bar.dmi * d,
            bar.channel * d,
        ]);
        x.extend(p.events.map(|t| f64::from(t > 0. && t <= at + 0.001)));
        x.extend([
            draw * age,
            rebound * age,
            draw * vol,
            persist * draw,
            fraction * rebound,
            d,
            d * draw,
            d * fraction,
            d * age,
            d * rebound,
            d * vol,
            d * persist,
        ]);
        x.iter().all(|v| v.is_finite()).then_some(x)
    }
}

/// A later break-even is a success. The closing observation is not used as
/// an executable price before the close. Labels stay private until settlement.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PendingOutcomes {
    rows: Vec<(f64, Vec<f64>)>,
    recovered: usize,
}
impl PendingOutcomes {
    pub fn checkpoint(&mut self, t: f64, features: Vec<f64>) {
        self.rows.push((t, features));
    }
    pub fn observe(&mut self, executable_net: f64) {
        if executable_net >= 0. {
            self.recovered = self.rows.len();
        }
    }
    pub fn settle(self, group: i64, end: f64, net: f64) -> Vec<Outcome> {
        self.rows
            .into_iter()
            .enumerate()
            .filter(|(_, r)| r.0 < end)
            .map(|(i, (at, inputs))| Outcome {
                at,
                end,
                group,
                inputs,
                failed: net < 0. && i >= self.recovered,
            })
            .collect()
    }
}
