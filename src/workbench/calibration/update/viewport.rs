//! Demand-driven, chart-only history. Requests contain a viewport, never
//! observations. Saved profile identity and the market are checked again by
//! the worker. It has no path into execution or paper positions.
mod queue;
mod replay;
use super::{
    Access, Head, Path, Source, Store, Value, archive, decode,
    directions::{History, Point, Query, Replayed},
    home, json,
};
use crate::{domain::fingerprint, workbench::catalog::Catalog};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(super) use queue::worker;
const DAY: i64 = 86400;
use super::super::history_model;
const CHART_VERSION: u32 = 2;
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

// Recompute independent signal inputs on a private copy. The shared,
// signed training archive must never supply a row or a cursor to this lane.
fn chart_source(root: &Path, profile: &Value, venue: &str) -> Result<Source> {
    let mut src = Source::local(root, profile)?;
    let choice = crate::workbench::profile::data_sources(profile)?.unwrap_or_default();
    let market = venue.parse()?;
    src.program.inputs = Some(choice.resolve(market, market));
    ensure!(
        src.bundle.index.refresh.is_some() || local_prices(&src, venue)?,
        "此历史数据源没有所选市场的公开行情补算配置"
    );
    Ok(src)
}

fn chart_key(src: &Source, venue: &str) -> Result<String> {
    fingerprint(&(
        "chart",
        CHART_VERSION,
        archive::key(&src.program, &src.bundle)?,
        venue,
        &src.program.inputs,
        &src.program.backfill,
    ))
}

// A local tape is a source of validated prices, never a source of saved
// decisions. It can only supply the exact contract and formula inputs.
fn local_prices(src: &Source, venue: &str) -> Result<bool> {
    let v = venue.parse()?;
    Ok(venue == src.bundle.index.venue
        && !src.program.plan.library.uses_open_interest()
        && src
            .program
            .inputs
            .as_ref()
            .is_some_and(|s| !s.changes_bars(v)))
}

fn resolution(src: &Source, venue: &str) -> u32 {
    let step = chart_step(venue, src.bundle.index.interval);
    // Preview only at a resolution all selectable markets can actually
    // publish. This has no effect on the live tick/10s reader.
    if step < 60
        && src.program.inputs.as_ref().is_some_and(|s| {
            s.candles()
                .iter()
                .any(|v| !super::feed::native(v.id(), step))
        })
    {
        60
    } else {
        step
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Lane {
    Tape,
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
        queue::directory(root)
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
        let native = local_prices(src, venue)?;
        let key = chart_key(src, venue)?;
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
        if native {
            add(Lane::Tape, data.start, data.until);
        }
        if data.refresh.is_none() {
            return Ok(jobs);
        }
        let step = i64::from(resolution(src, venue));
        let end = until.min(now - 1).div_euclid(step) * step;
        if end <= from {
            return Ok(jobs);
        }
        // Replay the requested weeks directly. No inherited signal cursor
        // and no walk across years of intervening training updates.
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
            end,
            from,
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

impl Overlay {
    fn append(&mut self, job: &Job, head: &Head, query: &Query) -> Result<()> {
        let h = head
            .history
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("图表计算未保存覆盖范围"))?;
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
            self.coverage.push([r.start, r.end]);
            self.estimated.push(Span {
                input: *r,
                source: job.lane,
                trained_until: (job.lane == Lane::Earlier).then_some(job.start),
            });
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Computed {
    key: String,
    digest: String,
    history: History,
}
impl Computed {
    fn read(dir: &Path, job: &Job) -> Result<Option<Self>> {
        let file = dir.join("computed.json");
        if !file.try_exists()? {
            return Ok(None);
        }
        let data: Self = decode(&home::read(&file, super::directions::HEAD_LIMIT)?)?;
        ensure!(
            data.key == job.key && data.digest == fingerprint(&(&job.key, &data.history))?,
            "图表计算版本或数据校验失败"
        );
        data.history.checked(job.start, job.end)?;
        Ok(Some(data))
    }
}

fn read_chart(q: &Query, root: &Path, view: [i64; 2], now: i64) -> Result<(Value, Vec<Job>)> {
    let src = chart_source(root, &q.profile, &q.venue)?;
    let data = &src.bundle.index;
    ensure!(data.symbol == q.symbol, "所选合约与策略不符");
    let key = chart_key(&src, &q.venue)?;
    let mut page = json!({"status":"ready","projection":true,"chart_version":CHART_VERSION,"symbol":q.symbol,"exchange":q.venue,
        "profile_id":q.profile["id"],"profile_fingerprint":fingerprint(&q.profile)?,
        "signal_version":key,"start":q.start,"end":q.end,"sample_seconds":resolution(&src, &q.venue),
        "timing":"quote","coverage":[],"rows":[]});
    let mut output = Overlay::default();
    let mut needed = Vec::new();
    for job in Job::plan(&src, &q.venue, view[0], view[1], now)? {
        let folder = job.folder(root);
        let mut through = job.start;
        if job.lane == Lane::Tape {
            if let Some(computed) = Computed::read(&folder, &job)? {
                let rows = computed.history.checked(job.start, job.end)?;
                page["latest_ts"] = json!(rows.last().map(|p| p.ts));
                if computed.history.since < job.end {
                    page["coverage"] = json!([[computed.history.since, job.end]]);
                }
                let first = rows.partition_point(|p| p.ts < q.start as f64);
                let last = rows.partition_point(|p| p.ts < q.end as f64);
                page["rows"] = json!(rows[first..last]);
                through = job.end;
            }
        } else if let Some(head) = Head::read(&folder, &key)? {
            output.append(&job, &head, q)?;
            through = head.at;
        }
        if through < job.end {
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
    let now = chrono::Utc::now().timestamp();
    let (q, root, result) = tokio::task::spawn_blocking(move || {
        let result = read_chart(&q, &root, view, now);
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
