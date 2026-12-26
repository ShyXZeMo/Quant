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
struct Point {
    ts: f64,
    pulse: i64,
    side: i8,
    price: f64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct History {
    since: i64,
    rows: Vec<Point>,
}

impl History {
    pub(super) fn new(since: i64) -> Self {
        Self {
            since,
            rows: vec![],
        }
    }

    pub(super) fn trim(&mut self, before: i64) {
        self.since = self.since.max(before);
        let first = self.rows.partition_point(|p| p.ts < self.since as f64);
        self.rows.drain(..first);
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

pub(crate) struct Query {
    pub venue: String,
    pub symbol: String,
    pub profile: Value,
    pub start: i64,
    pub end: i64,
}

impl Query {
    pub(crate) async fn page(self, db: &crate::storage::Store, workspace: &str) -> Result<Value> {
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
        let mut policy = source.program.profile.execution_modules;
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
            latest = Some(p.ts);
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
        if let Some(h) = head
            && let Some(tail) = h.history
        {
            ensure!(
                tail.since >= data.until && tail.since <= h.at && tail.rows.len() <= LIMIT,
                "增量信号边界无效"
            );
            let mut start = tail.since;
            for [a, b] in h.gaps {
                if b <= start {
                    continue;
                }
                ensure!(a < b && b <= h.at, "增量信号缺口无效");
                if a > start {
                    coverage.push([start, a]);
                }
                start = b;
            }
            if start < h.at {
                coverage.push([start, h.at]);
            }
            let mut prior = tail.since as f64;
            for row in tail.rows {
                ensure!(
                    row.ts >= prior
                        && row.ts <= h.at as f64
                        && matches!(row.side, -1 | 1)
                        && (1e-12..=1e12).contains(&row.price)
                        && row.pulse > 0
                        && row.pulse as f64 <= row.ts,
                    "增量信号记录无效"
                );
                prior = row.ts;
                if row.ts < h.at as f64 {
                    collect(row)?;
                }
            }
        }
        Ok(
            json!({"status":"ready","projection":true,"symbol":self.symbol,"exchange":self.venue,
            "profile_id":self.profile["id"],"profile_fingerprint":fingerprint(&self.profile)?,
            "signal_version":key,"start":self.start,"end":self.end,
            "sample_seconds":data.interval,"timing":"quote","coverage":coverage,
            "archive":policy.calibrated.archive,"latest_ts":latest,"rows":rows}),
        )
    }
}
