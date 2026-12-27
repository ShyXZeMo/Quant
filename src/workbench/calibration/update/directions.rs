//! Read-only chart of confirmed reference entries. The decision clock, not
//! the earlier raw pulse or a later exit, determines a marker's visibility.
use super::{Head, Signals, Source, Stamp, archive, home};
use crate::{
    backtest::calibrated,
    domain::{decode, fingerprint},
    learning::{release::Projection, runner::Sink, screen::Impulse},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const LIMIT: usize = 50_000;
pub(super) const HEAD_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) struct Point {
    pub ts: f64,
    pub pulse: i64,
    pub side: i8,
    pub price: f64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct History {
    since: i64,
    rows: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) replay: Vec<Replayed>,
}

/// Only the independent historical cursor produces these ranges. A range
/// records completed observations even if zero admissions occurred.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Replayed {
    pub start: i64,
    pub end: i64,
    pub seconds: u32,
    pub marks: u32,
    pub prints: bool,
}
impl Replayed {
    fn contains(&self, ts: f64) -> bool {
        self.start as f64 <= ts && ts < self.end as f64
    }
}
impl Head {
    pub(super) fn missing(&self, base: i64) -> Result<Vec<[i64; 2]>> {
        let since = self.history.as_ref().map_or(self.at, |h| h.since);
        ensure!(base <= since && since <= self.at, "增量信号边界无效");
        let mut missing = Vec::new();
        if since > base {
            missing.push([base, since]);
        }
        let mut prev = base;
        for &[a, b] in &self.gaps {
            ensure!(prev <= a && a < b && b <= self.at, "增量信号缺口无效");
            prev = b;
            if b > since {
                missing.push([a.max(since), b]);
            }
        }
        Ok(missing)
    }
}

fn confirmed(head: &Head, base: i64) -> Result<Vec<[i64; 2]>> {
    let mut verified = Vec::new();
    let mut start = base;
    for [a, b] in head.missing(base)? {
        if a > start {
            verified.push([start, a]);
        }
        start = b;
    }
    if start < head.at {
        verified.push([start, head.at]);
    }
    Ok(verified)
}

impl History {
    pub(super) fn new(since: i64) -> Self {
        Self {
            since,
            rows: vec![],
            replay: vec![],
        }
    }

    pub(super) fn trim(&mut self, before: i64) {
        self.since = self.since.max(before);
        let first = self.rows.partition_point(|p| p.ts < self.since as f64);
        self.rows.drain(..first);
        self.replay.retain(|r| r.end > self.since);
        if let Some(r) = self.replay.first_mut() {
            r.start = r.start.max(self.since);
        }
    }

    pub(super) fn covered(&mut self, mut r: Replayed) {
        r.start = r.start.max(self.since);
        if r.start >= r.end {
            return;
        }
        if let Some(prev) = self.replay.last_mut()
            && prev.end == r.start
            && prev.seconds == r.seconds
            && prev.marks == r.marks
            && prev.prints == r.prints
        {
            prev.end = r.end;
        } else {
            self.replay.push(r);
        }
    }
    pub(super) fn checked(&self, base: i64, at: i64) -> Result<&[Point]> {
        ensure!(
            self.since >= base && self.since <= at && self.rows.len() <= LIMIT,
            "增量信号边界无效"
        );
        let mut prior = self.since as f64;
        for row in &self.rows {
            ensure!(
                row.ts >= prior
                    && row.ts <= at as f64
                    && matches!(row.side, -1 | 1)
                    && (1e-12..=1e12).contains(&row.price)
                    && row.pulse > 0
                    && row.pulse as f64 <= row.ts,
                "增量信号记录无效"
            );
            prior = row.ts;
        }
        Ok(&self.rows)
    }
    fn record(&mut self, row: Point) {
        if row.ts < self.since as f64 {
            return;
        }
        // The learner can report the same open reference at every sample,
        // and opposite sides can settle out of order.
        let Err(at) = self
            .rows
            .binary_search_by(|p| p.ts.total_cmp(&row.ts).then(p.pulse.cmp(&row.pulse)))
        else {
            return;
        };
        self.rows.insert(at, row);
        if self.rows.len() > LIMIT {
            self.trim(self.rows[LIMIT / 10].ts as i64 + 1);
        }
    }
}

pub(super) struct Observer<'a> {
    pub(super) history: &'a mut History,
    pub(super) recent: &'a mut Signals,
}
impl Sink for Observer<'_> {
    fn changed(&mut self, p: &Projection) -> Result<()> {
        self.history.record(Point {
            ts: p.start,
            pulse: p.order.pulse.at,
            side: p.order.side,
            price: p.order.price,
        });
        Ok(())
    }
    fn decision(&mut self, p: Projection) -> Result<()> {
        self.changed(&p)
    }
    fn signal(&mut self, s: &Impulse) {
        self.recent.signal(s);
    }
}

#[derive(Clone)]
pub(crate) struct Query {
    pub venue: String,
    pub symbol: String,
    pub profile: Value,
    pub start: i64,
    pub end: i64,
}

impl Query {
    pub(crate) async fn page(
        self,
        db: &crate::storage::Store,
        access: &crate::workspace::Access,
        visible: Option<[i64; 2]>,
    ) -> Result<Value> {
        let workspace = &access.workspace;
        if let Some(view) = visible {
            return super::viewport::page(self, db, access, view).await;
        }
        let root = home::root(db, workspace)?;
        let signals = crate::workbench::calibrated::root(db, workspace);
        let result = tokio::task::spawn_blocking(move || self.read(&root, &signals)).await?;
        match result {
            Err(err)
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                anyhow::bail!("当前工作区尚无该策略版本的完整信号归档")
            }
            other => other,
        }
    }

    pub(crate) fn read(self, root: &Path, signals: &Path) -> Result<Value> {
        let source = Source::local(root, signals, &self.profile)?;
        self.verified(&source, signals)
    }
    pub(super) fn verified(&self, source: &Source, signals: &Path) -> Result<Value> {
        let data = &source.bundle.index;
        ensure!(
            data.symbol == self.symbol && data.venue == self.venue,
            "此策略的历史信号归档对应 {} {}，请切换图表行情",
            data.venue,
            data.symbol
        );
        let key = archive::key(&source.program, &source.bundle)?;
        let dir = source.cache.join(&key);
        let status = home::read(&dir.join("status.json"), 65536)
            .context("当前策略参数尚无已校验的信号归档")?;
        let stamp: Stamp = decode(&status)?;
        let src = stamp.source;
        let mut policy = source.program.profile.execution_modules.clone();
        ensure!(
            src.start == data.start
                && src.until == data.until
                && src.inputs == policy.calibrated.inputs
                && src.archive.len() == 64
                && src.archive.bytes().all(|b| b.is_ascii_hexdigit()),
            "历史信号归档版本不匹配"
        );
        policy.calibrated = src;
        let path = signals.join(&policy.calibrated.archive);
        let base = calibrated::admissions(&path, &policy)?;
        let head = Head::read(&dir, &key)?;
        let mut coverage = vec![[data.start, data.until]];
        let mut rows = vec![];
        let mut latest = None;
        let mut collect = |p: Point| -> Result<()> {
            latest = Some(latest.map_or(p.ts, |t: f64| t.max(p.ts)));
            if p.ts >= self.start as f64 && p.ts < self.end as f64 {
                ensure!(rows.len() < LIMIT, "图表信号过多，请缩小区间");
                rows.push(p);
            }
            Ok(())
        };
        for (ts, e) in base {
            collect(Point {
                ts,
                pulse: e.id,
                side: e.side,
                price: e.quote,
            })?;
        }
        let mut repaired = Vec::new();
        let mut progress = None;
        if let Some(h) = &head {
            let verified = confirmed(h, data.until)?;
            if let Some(tail) = &h.history {
                for &row in tail.checked(data.until, h.at)? {
                    if verified
                        .iter()
                        .any(|&[a, b]| row.ts >= a as f64 && row.ts < b as f64)
                    {
                        collect(row)?;
                    }
                }
            }
            coverage.extend(verified);
            let holes = h.missing(data.until)?;
            let extra = if holes.is_empty() {
                None
            } else {
                Head::read(&dir.join("history"), &key).ok().flatten()
            };
            let through = extra.as_ref().map_or(data.until, |x| x.at);
            progress = super::repair::status(&dir, &holes, through);
            if let Some(extra) = extra
                && let Some(history) = extra.history
            {
                let mut prior = history.since;
                for &run in &history.replay {
                    ensure!(
                        run.start >= prior
                            && run.end > run.start
                            && run.end <= extra.at
                            && run.seconds > 0
                            && run.marks > 0,
                        "历史补算范围无效"
                    );
                    prior = run.end;
                    for &[a, b] in &holes {
                        let (start, end) = (run.start.max(a), run.end.min(b));
                        if start >= end {
                            continue;
                        }
                        repaired.push(Replayed { start, end, ..run });
                        coverage.push([start, end]);
                    }
                }
                for &row in history.checked(data.until, extra.at)? {
                    let k = repaired.partition_point(|r| r.end as f64 <= row.ts);
                    if repaired.get(k).is_some_and(|r| r.contains(row.ts)) {
                        collect(row)?;
                    }
                }
            }
        }
        coverage.sort_unstable();
        rows.sort_by(|a, b| a.ts.total_cmp(&b.ts).then(a.pulse.cmp(&b.pulse)));
        rows.dedup_by_key(|row| (row.ts.to_bits(), row.pulse));
        Ok(
            json!({"status":"ready","projection":true,"symbol":self.symbol,"exchange":self.venue,
            "profile_id":self.profile["id"],"profile_fingerprint":fingerprint(&self.profile)?,
            "signal_version":key,"start":self.start,"end":self.end,
            "sample_seconds":data.interval,"timing":"quote","coverage":coverage,
            "archive_range":[data.start,data.until],"replayed":repaired,"history_repair":progress,
            "archive":policy.calibrated.archive,"latest_ts":latest,"rows":rows}),
        )
    }
}
