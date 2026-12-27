//! Demand-driven, chart-only history. Requests contain a viewport, never
//! observations. Saved profile identity and the market are checked again by
//! the worker. It has no path into execution or paper positions.
mod queue;
mod replay;
use super::{
    Access, Head, Path, Source, Store, Value, archive, decode,
    directions::{Point, Query, Replayed},
    home, json,
};
use crate::{domain::fingerprint, workbench::catalog::Catalog};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(super) use queue::worker;
const DAY: i64 = 86400;
use super::super::history_model::{self, WEEK};
const FIRST: i64 = 1_514_764_800;

// Align the requested range, replay engine and chart metadata to the
// resolution that this market actually provides.
fn chart_step(venue: &str, interval: u32) -> u32 {
    if super::feed::native(venue, interval) {
        interval
    } else {
        60
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Lane {
    Base,
    Tail,
    Earlier,
    Market,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Job {
    id: String,
    key: String,
    venue: String,
    lane: Lane,
    start: i64,
    end: i64,
}
impl Job {
    fn folder(&self, root: &Path) -> PathBuf {
        root.join("cache/chart-v1")
            .join(&self.key)
            .join(&self.venue)
            .join(format!("{:?}-{}", self.lane, self.start))
    }
    fn same(&self, other: &Job) -> bool {
        self.lane == other.lane
            && self.start == other.start
            && self.key == other.key
            && self.venue == other.venue
    }
    fn plan(src: &Source, venue: &str, from: i64, until: i64, now: i64) -> Result<Vec<Self>> {
        let data = &src.bundle.index;
        let native = venue == data.venue;
        let key = archive::key(&src.program, &src.bundle)?;
        let id = &src.program.profile.id;
        let mut jobs = Vec::new();
        let mut add = |lane, start, end| {
            if start < end {
                jobs.push(Job {
                    id: id.clone(),
                    key: key.clone(),
                    venue: venue.into(),
                    lane,
                    start,
                    end,
                });
            }
        };
        if native && !archive_available(src, &key)? {
            add(Lane::Base, data.start, data.until);
        }
        if data.refresh.is_none() {
            return Ok(jobs);
        }
        let step = i64::from(chart_step(venue, data.interval));
        let end = until.min(now - 1).div_euclid(step) * step;
        if end <= from {
            return Ok(jobs);
        }
        // Never ask the worker to replay years of intervening history to
        // show one recent day. Use the real cursor while it is reachable,
        // otherwise warm up a separate, bounded chart window.
        let mut market_from = from.max(data.start);
        let mut market_to = end;
        if native {
            let base = data.until;
            let at = Head::read(&src.cache.join(&key), &key)?.map_or(base, |h| h.at);
            ensure!(at >= base, "增量信号边界无效");
            market_from = from.max(base);
            if end > at && end - at <= WEEK {
                add(Lane::Tail, base, end);
                market_to = at;
            }
            // Existing automatic repair owns closed gaps behind its own
            // checkpoint. Manual sources may still request a chart estimate.
            if src.program.auto_update {
                market_from = market_from.max(at);
            }
        }
        let mut weekly = |lane, lower: i64, mut t: i64, earliest: i64| {
            let earliest = earliest.max(lower);
            while t > earliest {
                let start = history_model::week(t - 1).max(lower);
                add(lane, start, t);
                t = start;
            }
        };
        weekly(
            Lane::Market,
            if native { data.until } else { data.start },
            market_to,
            market_from,
        );
        // Never backdate an existing model. Only locally trained public
        // datasets may fit earlier models from strictly earlier prices.
        if from < data.start && super::super::provision::is_trained(&src.bundle) {
            weekly(Lane::Earlier, FIRST, end.min(data.start), from);
        }
        Ok(jobs)
    }
}

#[derive(Default, Serialize)]
struct Overlay {
    coverage: Vec<[i64; 2]>,
    estimated: Vec<Span>,
    rows: Vec<Point>,
    pending: bool,
    retry: bool,
    retry_seconds: Option<i64>,
    latest: Option<f64>,
}
#[derive(Serialize)]
struct Span {
    #[serde(flatten)]
    input: Replayed,
    source: Lane,
    #[serde(skip_serializing_if = "Option::is_none")]
    trained_until: Option<i64>,
}

fn uncovered(start: i64, end: i64, covered: &[[i64; 2]]) -> Vec<[i64; 2]> {
    let mut missing = Vec::new();
    let mut pos = start;
    for &[left, right] in covered {
        if pos >= end {
            break;
        }
        if left > pos {
            missing.push([pos, left.min(end)]);
        }
        pos = pos.max(right);
    }
    if pos < end {
        missing.push([pos, end]);
    }
    missing
}

impl Overlay {
    fn append(
        &mut self,
        job: &Job,
        head: &Head,
        verified: &[[i64; 2]],
        query: &Query,
    ) -> Result<()> {
        let Some(h) = head.history.as_ref() else {
            return Ok(());
        };
        let mut first = self.estimated.len();
        let mut prior = job.start;
        for r in &h.replay {
            ensure!(
                r.start >= prior
                    && r.start < r.end
                    && r.end <= head.at
                    && r.seconds > 0
                    && r.marks > 0,
                "预览补算范围无效"
            );
            prior = r.end;
            for [start, end] in uncovered(r.start, r.end, verified) {
                self.coverage.push([start, end]);
                self.estimated.push(Span {
                    input: Replayed { start, end, ..*r },
                    source: job.lane,
                    trained_until: (job.lane == Lane::Earlier).then_some(job.start),
                });
            }
        }
        for p in h.checked(job.start, head.at)? {
            while self
                .estimated
                .get(first)
                .is_some_and(|v| v.input.end as f64 <= p.ts)
            {
                first += 1;
            }
            if self
                .estimated
                .get(first)
                .is_none_or(|v| v.input.start as f64 > p.ts)
            {
                continue;
            }
            self.latest = Some(self.latest.map_or(p.ts, |old| old.max(p.ts)));
            if p.ts >= query.start as f64 && p.ts < query.end as f64 {
                ensure!(self.rows.len() < 50_000, "预览信号过多，请缩小区间");
                self.rows.push(*p);
            }
        }
        Ok(())
    }
}

// A workspace restore can preserve the signal index while dropping the
// disposable price bundle. Re-publish only from its own verified source.
fn archive_available(src: &Source, key: &str) -> Result<bool> {
    let path = src.cache.join(key).join("status.json");
    if !path.try_exists()? {
        return Ok(false);
    }
    let stamp: super::Stamp = decode(&home::read(&path, 65536)?)?;
    let name = stamp.source.archive;
    ensure!(
        name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()),
        "信号归档版本无效"
    );
    Ok(crate::backtest::calibrated::bundle_ready(
        &src.signals.join(name),
    ))
}

fn read_chart(
    q: &Query,
    root: &Path,
    signals: &Path,
    view: [i64; 2],
    now: i64,
) -> Result<(Value, Vec<Job>)> {
    let src = Source::local(root, signals, &q.profile)?;
    let data = &src.bundle.index;
    ensure!(data.symbol == q.symbol, "所选合约与策略不符");
    let key = archive::key(&src.program, &src.bundle)?;
    let same = data.venue == q.venue;
    let known = same && archive_available(&src, &key)?;
    let mut page = if known {
        q.verified(&src, signals)?
    } else {
        json!({"status":"ready","projection":true,"symbol":q.symbol,"exchange":q.venue,
            "profile_id":q.profile["id"],"profile_fingerprint":fingerprint(&q.profile)?,
            "signal_version":key,"start":q.start,"end":q.end,"sample_seconds":chart_step(&q.venue, data.interval),
            "timing":"quote","coverage":[],"rows":[],"replayed":[]})
    };
    let verified: Vec<[i64; 2]> = serde_json::from_value(page["coverage"].clone())?;
    let mut output = Overlay::default();
    let mut needed = Vec::new();
    for job in Job::plan(&src, &q.venue, view[0], view[1], now)? {
        if job.lane != Lane::Base
            && uncovered(job.start.max(view[0]), job.end, &verified).is_empty()
        {
            continue;
        }
        let folder = job.folder(root);
        let mut through = job.start;
        if job.lane != Lane::Base
            && let Some(head) = Head::read(&folder, &key)?
        {
            output.append(&job, &head, &verified, q)?;
            through = head.at;
        }
        if job.lane == Lane::Base || !uncovered(through.max(view[0]), job.end, &verified).is_empty()
        {
            if let Some(at) = queue::delayed(&folder, now) {
                output.retry = true;
                let seconds = at - now;
                output.retry_seconds =
                    Some(output.retry_seconds.map_or(seconds, |old| old.min(seconds)));
            }
            needed.push(job);
        }
    }
    output
        .rows
        .sort_by(|a, b| a.ts.total_cmp(&b.ts).then(a.pulse.cmp(&b.pulse)));
    output.coverage.sort_unstable();
    output.pending = !needed.is_empty();
    if output.retry
        && needed
            .iter()
            .any(|job| queue::delayed(&job.folder(root), now).is_none())
    {
        output.retry = false;
        output.retry_seconds = None;
    }
    page["chart"] = json!(output);
    Ok((page, needed))
}

// The browser serializes a JSON number such as 1.0 as 1. Keep the full
// saved document check for queue admission, allowing only exact, lossless
// numeric representation changes. The worker independently reopens the
// saved profile and checks the compiled market/model key before doing work.
fn same_preview(saved: &Value, shown: &Value) -> bool {
    match (saved, shown) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same_preview(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_preview(x, y))
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            const JS_SAFE: f64 = 9_007_199_254_740_991.0;
            a.as_f64()
                .is_some_and(|n| n.abs() <= JS_SAFE && Some(n) == b.as_f64())
        }
        _ => saved == shown,
    }
}

pub(super) async fn page(q: Query, db: &Store, a: &Access, view: [i64; 2]) -> Result<Value> {
    ensure!(
        view[0] >= q.start && view[0] < view[1] && view[1] <= q.end,
        "预览范围超出请求区间"
    );
    let root = home::root(db, &a.workspace)?;
    let signals = crate::workbench::calibrated::root(db, &a.workspace);
    let now = chrono::Utc::now().timestamp();
    let (q, root, result) = tokio::task::spawn_blocking(move || {
        let result = read_chart(&q, &root, &signals, view, now);
        (q, root, result)
    })
    .await?;
    let (mut page, needed) = result?;
    if !needed.is_empty() {
        let saved = if a.can_write() {
            let catalog = Catalog::load(db, a, None).await?;
            catalog
                .find(&needed[0].id)
                .is_some_and(|saved| same_preview(saved, &q.profile))
        } else {
            false
        };
        if saved {
            let _lock = db.write_guard()?;
            queue::request(&root, needed)?;
        } else {
            page["chart"]["pending"] = json!(false);
            page["chart"]["observe"] = json!(!a.can_write());
            page["chart"]["reason"] = json!(if a.can_write() {
                "保存策略后补算"
            } else {
                "共享只读"
            });
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests;
