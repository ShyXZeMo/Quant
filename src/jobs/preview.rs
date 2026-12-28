//! Read-only progress. A tail is a fresh, chronological run with its own
//! warmup and starting capital. Never concatenate its P&L with an older
//! segment, reuse its checkpoint or make it available to execution.
use super::{Lease, Preparation};
use crate::{
    backtest::{self, Summary},
    config::Job,
    engine::{Equity, Stats},
    storage::Store,
    workbench::{
        calibration,
        replay::{Research, input_stamp},
        tape::Source,
    },
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Display {
    pub(super) latest: Option<Snapshot>,
    pub(super) running: Option<Snapshot>,
    pub(super) loading_from: Option<i64>,
    pub(super) loaded_from: Option<i64>,
    pub(super) transfer: Option<Transfer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) activity: Option<Activity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Activity {
    pub label: String,
    pub done: u64,
    pub total: u64,
}

impl Display {
    pub(crate) fn message(&self) -> Option<String> {
        if let Some(file) = &self.transfer {
            let label = if file.received == file.total {
                "校验 Gate 成交月档"
            } else {
                "下载 Gate 成交月档"
            };
            return Some(format!(
                "{label} · {} {} · {:.1} / {:.1} MiB",
                file.symbol,
                file.month,
                file.received as f64 / 1048576.,
                file.total as f64 / 1048576.
            ));
        }
        if let Some(work) = &self.activity {
            let prefix = if self.loading_from.is_some() {
                "预览 · "
            } else {
                ""
            };
            return Some(if work.total > 0 {
                format!("{prefix}{} · {} / {}", work.label, work.done, work.total)
            } else {
                format!("{prefix}{}", work.label)
            });
        }
        self.loading_from.map(|_| {
            if self.latest.is_some() {
                "扩展最近时段预览".to_owned()
            } else {
                "回测最近时段".to_owned()
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Transfer {
    pub symbol: String,
    pub month: String,
    pub received: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Snapshot {
    start: i64,
    end: i64,
    capital: f64,
    equity: f64,
    max_drawdown_pct: f64,
    trades: u64,
    wins: u64,
    fills: u64,
    replaced: bool,
    curve: Vec<(i64, f64)>,
}

impl Snapshot {
    pub(super) fn new(job: &Job) -> Self {
        let start = job.data.trade_from.unwrap_or_default();
        let capital = job.simulation.capital;
        Self {
            start,
            end: start,
            capital,
            equity: capital,
            max_drawdown_pct: 0.,
            trades: 0,
            wins: 0,
            fills: 0,
            replaced: !job.data.replacements.is_empty(),
            curve: vec![(start, capital)],
        }
    }

    fn point(&mut self, time: i64, equity: f64) {
        self.end = time;
        self.equity = equity;
        if let Some(point) = self.curve.last_mut().filter(|v| v.0 == time) {
            point.1 = equity;
        } else {
            self.curve.push((time, equity));
        }
        // Keep extrema as well as endpoints. A long backtest must never
        // turn a status request into an unbounded equity download.
        if self.curve.len() > 160 {
            let mut shorter = vec![self.curve[0]];
            for group in self.curve[1..self.curve.len() - 1].chunks(4) {
                let cmp = |x: &&(i64, f64), y: &&(i64, f64)| x.1.total_cmp(&y.1);
                let a = group.iter().min_by(cmp).unwrap();
                let b = group.iter().max_by(cmp).unwrap();
                for p in group {
                    if p == a || p == b {
                        shorter.push(*p)
                    }
                }
            }
            shorter.push((time, equity));
            self.curve = shorter;
        }
    }

    pub(super) fn observe(&mut self, p: &Equity, stats: &Stats) {
        if p.ts <= self.start || p.ts < self.end || !p.equity.is_finite() {
            return;
        }
        self.point(p.ts, p.equity);
        self.trades = stats.completed;
        self.wins = stats.wins;
        self.fills = stats.fills;
        self.max_drawdown_pct = stats.max_drawdown_pct;
    }

    fn finish(mut self, s: &Summary) -> Self {
        self.point(s.end, s.equity);
        self.trades = s.closed_trades;
        self.wins = s.wins;
        self.fills = s.fills;
        self.max_drawdown_pct = s.max_drawdown_pct;
        self
    }
}

pub(super) async fn save(
    db: &mut sqlx::SqliteConnection,
    lease: &Lease,
    preview: &Display,
) -> Result<()> {
    let payload = serde_json::to_string(preview)?;
    sqlx::query("INSERT INTO desk_replay_progress(job_id,attempt,payload)
        SELECT j.id,j.attempt,? FROM jobs j JOIN desk_runs d ON j.id=d.job_id AND j.workspace=d.workspace
        WHERE j.id=? AND j.workspace=? AND j.attempt=? AND j.status='running' AND j.lease_until>unixepoch()
        ON CONFLICT(job_id) DO UPDATE SET payload=excluded.payload,attempt=excluded.attempt
        WHERE payload<>excluded.payload OR attempt<>excluded.attempt")
        .bind(payload).bind(&lease.id).bind(&lease.workspace).bind(&lease.attempt).execute(db).await?;
    Ok(())
}

pub(super) async fn publish(db: &Store, lease: &Lease, view: &Display) -> Result<()> {
    let _guard = db.write_guard()?;
    let mut connection = db.app.acquire().await?;
    save(&mut connection, lease, view).await
}

fn windows(from: i64, until: i64, step: u32) -> Vec<i64> {
    const DAY: i64 = 86400;
    let duration = until - from;
    let first = if duration < 3 * DAY { DAY / 4 } else { DAY };
    // Geometric growth and a fixed sample budget bound the extra work.
    [first, 7 * DAY, 30 * DAY, 90 * DAY]
        .into_iter()
        .filter(|&span| {
            span * 2 < duration && span / i64::from(step) <= 270_000 && span % i64::from(step) == 0
        })
        .map(|span| until - span)
        .collect()
}

async fn tail(
    db: &Store,
    access: &Access,
    run: &Research,
    start: i64,
    parent: &Preparation,
) -> Result<Snapshot> {
    let mut recent = run.clone();
    recent.from = start;
    recent.start = input_stamp(start)?;
    calibration::resize(db, &access.workspace, &mut recent)?;
    let tracker = parent.temporary(db, access)?;
    let bars = (recent.until - start) as u64 / u64::from(recent.sample_seconds);
    tracker.activity("读取 K 线", 0, bars);
    let job = if calibration::selected(&recent.profile) {
        calibration::prepare(db, &access.workspace, &recent, &tracker).await?
    } else {
        let source = Source::open(db, access, &recent.source)?;
        recent.prepare_tracked(db, access, source, &tracker).await?
    };
    db.check_basis(access, &job).await?;
    let root = tracker.scratch().context("预览目录不可用")?.to_owned();
    tracker.activity("模拟撮合", 0, bars);
    let stop = Arc::new(());
    let alive = Arc::downgrade(&stop);
    let result = tokio::task::spawn_blocking(move || {
        let mut view = Snapshot::new(&job);
        let s = backtest::run_observed(
            &job,
            &root.join("inputs"),
            &root.join("report"),
            None,
            |done, _| {
                ensure!(alive.strong_count() > 0, "预览已取消");
                tracker.change(|v| {
                    if let Some(work) = &mut v.activity {
                        work.done = done.min(work.total);
                    }
                });
                Ok(())
            },
            &mut |p, s| view.observe(p, s),
        )?;
        ensure!(
            s.start == start && s.end == recent.until,
            "回测预览范围不一致"
        );
        Ok::<_, anyhow::Error>(view.finish(&s))
    })
    .await?;
    drop(stop);
    result
}

// A preview is optional. Never make a preview-only warmup, timeout or
// cache miss a prerequisite for the requested full backtest.
pub(super) async fn prepare(
    db: &Store,
    access: &Access,
    lease: &Lease,
    run: &Research,
    p: &Preparation,
) -> Result<()> {
    if !run.uses_public_history() && run.source != "sample" {
        return Ok(());
    }
    let windows = windows(run.from, run.until, run.sample_seconds);
    if windows.is_empty() {
        return Ok(());
    }
    let skip: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM desk_follow_exports WHERE job_id=?1)
        OR EXISTS(SELECT 1 FROM desk_follows WHERE seed=?1)
        OR EXISTS(SELECT 1 FROM desk_runs d JOIN jobs j ON j.id=d.job_id
          WHERE d.workspace=?2 AND d.request_key=(SELECT request_key FROM desk_runs WHERE job_id=?1)
            AND d.hidden=0 AND j.status='completed')",
    )
    .bind(&lease.id)
    .bind(&lease.workspace)
    .fetch_one(&db.app)
    .await?;
    if skip {
        return Ok(());
    }
    for start in windows {
        p.change(|v| v.loading_from = Some(start));
        // Each source enforces its own per-page timeouts. A healthy
        // transfer can take longer than two minutes on an older month.
        let Ok(latest) = Box::pin(tail(db, access, run, start, p)).await else {
            break;
        };
        p.change(|v| {
            v.latest = Some(latest);
            v.activity = None;
            v.loaded_from = Some(start)
        });
        // The lease loop flushes this snapshot. Never start a writer
        // here: the same task can suspend us mid-transaction to renew
        // the lease and would then wait for its own SQLite write lock.
    }
    p.change(|v| {
        v.loading_from = None;
        v.activity = None;
        v.transfer = None;
    });
    Ok(())
}

#[cfg(test)]
mod tests;
