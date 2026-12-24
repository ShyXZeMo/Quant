//! Closed-trade evidence comes only from a finished replay. No second account
//! runs beside the decision engine. Every observation has an availability time.
use super::{Checkpoint, verify};
use crate::{
    config::Job,
    domain::{fingerprint, valid_id},
    engine::Stats,
    storage::read_json,
    strategy::Sizing,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

// Keep each of the first 1,024 outcomes. Thereafter retain 64 cumulative
// observations per doubling. At one bar per second through year 9999 and up
// to two simultaneous closes, at most 2,945 such snapshots can be produced.
// The schedule depends only on past outcomes, never the length of the report.
const LIMIT: usize = 3072;

fn bucket(count: u64) -> u64 {
    let power = count.max(1).ilog2();
    if power < 10 {
        return count;
    }
    1024 + u64::from(power - 10) * 64 + ((count - (1 << power)) >> (power - 6))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub visible_at: i64,
    pub wins: u64,
    pub losses: u64,
    pub win_r: f64,
    pub loss_r: f64,
}

impl Sample {
    pub fn count(&self) -> u64 {
        self.wins.saturating_add(self.losses)
    }

    pub fn rates(&self, minimum: usize) -> Option<(f64, f64)> {
        if self.count() < minimum as u64
            || self.wins < 2
            || self.losses < 2
            || self.win_r <= 0.
            || self.loss_r <= 0.
        {
            return None;
        }
        let win = self.wins as f64 / self.count() as f64;
        let odds = (self.win_r / self.wins as f64) / (self.loss_r / self.losses as f64);
        Some((win, odds))
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Settlements {
    points: Vec<Sample>,
    #[serde(default)]
    observed: u64,
}

impl Settlements {
    pub(super) fn observe(&mut self, visible_at: i64, stats: &Stats) {
        let count = stats.wins + stats.losses;
        if count == self.observed {
            return;
        }
        let prev = std::mem::replace(&mut self.observed, count);
        if bucket(prev) != bucket(count) {
            self.record(visible_at, stats)
        }
    }

    fn record(&mut self, visible_at: i64, stats: &Stats) {
        let sample = Sample {
            visible_at,
            wins: stats.wins,
            losses: stats.losses,
            win_r: stats.win_r,
            loss_r: stats.loss_r,
        };
        if let Some(prev) = self.points.last_mut() {
            if prev.count() == sample.count() {
                return;
            }
            if prev.visible_at == visible_at {
                *prev = sample;
                return;
            }
        }
        self.points.push(sample);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Basis {
    pub source: String,
    pub scope: String,
    pub points: Vec<Sample>,
}

fn scope(job: &Job) -> Result<String> {
    let mut strategy = job.strategy.clone();
    // Names and position sizing can change. Signals, cost assumptions,
    // protections, contract, and time resolution must match the source.
    strategy.id.clear();
    strategy.name.clear();
    strategy.sizing = Sizing::Lots { lots: 1 };
    fingerprint(&(
        &strategy,
        &job.instrument,
        &job.simulation,
        job.data.interval_secs,
    ))
}

impl Basis {
    pub fn before(&self, decision: i64) -> Option<&Sample> {
        let count = self.points.partition_point(|p| p.visible_at < decision);
        self.points[..count].last()
    }

    pub(crate) fn validate(&self, job: &Job, minimum: usize) -> Result<()> {
        ensure!(
            valid_id(&self.source) && self.scope == scope(job)?,
            "样本回测的信号、风控、合约、周期或成本与当前策略不一致，请重新选择"
        );
        ensure!((1..=LIMIT).contains(&self.points.len()), "回测样本数量异常");
        let mut previous: Option<&Sample> = None;
        for p in &self.points {
            ensure!(
                p.visible_at > 0
                    && p.count() > 0
                    && p.count() < u64::MAX
                    && p.win_r.is_finite()
                    && p.loss_r.is_finite()
                    && p.win_r >= 0.
                    && p.loss_r >= 0.
                    && previous.is_none_or(|q| p.visible_at > q.visible_at
                        && p.count() > q.count()
                        && p.wins >= q.wins
                        && p.losses >= q.losses
                        && p.win_r >= q.win_r
                        && p.loss_r >= q.loss_r),
                "回测样本时间或统计值无效"
            );
            previous = Some(p);
        }
        ensure!(
            previous.and_then(|p| p.rates(minimum)).is_some(),
            "回测须有至少 {minimum} 笔完整平仓、两笔盈利和两笔亏损，并有有效止损风险"
        );
        Ok(())
    }
}

/// Verify the published report and freeze its statistics into the next job.
/// Version 0.1 reports have only the terminal totals, available after the last bar.
pub fn basis(dir: &Path, source: String) -> Result<Basis> {
    verify(dir)?;
    let job: Job = read_json(&dir.join("job.json"))?;
    let mut cp: Checkpoint = read_json(&dir.join("checkpoint.json"))?;
    let last = cp.engine.last.context("报告缺少最终行情")?;
    let stats = &cp.engine.account.stats;
    ensure!(
        stats.wins + stats.losses > 0,
        "所选回测没有非零盈亏的完整平仓记录"
    );
    cp.settlements.record(last.visible(), stats);
    Ok(Basis {
        source,
        scope: scope(&job)?,
        points: cp.settlements.points,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longer_reports_never_replace_an_earlier_observation() {
        let mut snapshots = Settlements::default();
        let mut stats = Stats::default();
        for i in 1..=1500 {
            stats.wins = i;
            stats.completed = i;
            snapshots.observe(i as i64, &stats);
        }
        let prefix = snapshots.points.clone();
        for i in 1501..=100_000 {
            stats.wins = i;
            stats.completed = i;
            snapshots.observe(i as i64, &stats);
        }
        assert!(snapshots.points.starts_with(&prefix));
        assert_eq!(snapshots.points[1023].wins, 1024);
        assert!(snapshots.points.len() < LIMIT);
        assert!(bucket(2 * 253402300799) < LIMIT as u64);
        snapshots.record(100_000, &stats);
        assert_eq!(snapshots.points.last().unwrap().wins, 100_000);
    }

    #[test]
    fn combine_closes_published_at_the_same_instant() {
        let mut snapshots = Settlements::default();
        let mut stats = Stats {
            completed: 1,
            wins: 1,
            ..Stats::default()
        };
        snapshots.observe(100, &stats);
        stats.losses += 1;
        stats.completed += 1;
        snapshots.observe(100, &stats);
        assert_eq!(snapshots.points.len(), 1);
        assert_eq!(snapshots.points[0].count(), 2);
    }
}
