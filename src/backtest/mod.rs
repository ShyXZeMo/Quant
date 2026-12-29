//! Streaming replay. A failed or cancelled attempt is never published.
pub mod calibrated;
pub(crate) mod follow;
mod history;
mod ordered;
use history::Settlements;
pub use history::{Basis, Sample, basis};
mod report;
pub mod scan;
mod trace;
pub(crate) use report::is_report_file;
pub use report::{Manifest, Preview, Summary, verify};
pub use trace::trace;

use crate::{
    ENGINE_VERSION,
    config::Job,
    domain::{Bar, fingerprint},
    engine::Engine,
    exchange::replay_step,
    market::archive::{self, TapeHash},
    storage::{Staging, read_json, write_json},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    scope: String,
    history: String,
    events: String,
    engine: Engine,
    #[serde(default)]
    settlements: Settlements,
}

fn scope(job: &Job) -> Result<String> {
    if let Some(ordered) = job.data.ordered {
        return fingerprint(&("ordered", ordered, job));
    }
    fingerprint(&(
        job.decision_version()?,
        &job.instrument,
        &job.simulation,
        &job.strategy,
        job.data.interval_secs,
    ))
}
fn event_history(job: &Job, now: i64) -> Result<String> {
    crate::market::Publications::default().through(job, now)
}

impl Checkpoint {
    fn load(dir: &Path, job: &Job) -> Result<Self> {
        let manifest = verify(dir)?;
        let cp: Self = read_json(&dir.join("checkpoint.json"))?;
        ensure!(
            matches!(
                manifest.engine_version.as_str(),
                "0.1.0" | "0.2.0" | "0.3.0" | ENGINE_VERSION
            ) && cp.scope == scope(job)?,
            "续算需要相同的引擎、策略、合约、成本与采样周期"
        );
        ensure!(
            cp.engine.samples > 0 && cp.history == manifest.tape_sha256,
            "检查点与报告不一致"
        );
        let last = cp.engine.last.context("检查点无最终行情")?;
        ensure!(
            cp.events == event_history(job, last.visible())?,
            "历史可见事件、持仓量或联动行情已修订，需全量重放"
        );
        Ok(cp)
    }
}

pub fn run(
    job: &Job,
    archives: &Path,
    output: &Path,
    resume: Option<&Path>,
    progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<Summary> {
    run_observed(job, archives, output, resume, progress, &mut |_, _| {})
}

// A read-only projection of state after settlement. It cannot feed data,
// make decisions, change clocks, or publish a partial checkpoint.
pub(crate) type Observe<'a> = dyn FnMut(&crate::engine::Equity, &crate::engine::Stats) + 'a;

pub(crate) fn run_observed(
    job: &Job,
    archives: &Path,
    output: &Path,
    resume: Option<&Path>,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
    observe: &mut Observe<'_>,
) -> Result<Summary> {
    if job.data.ordered.is_some() {
        ensure!(resume.is_none(), "固定逐笔归档使用自己的回放区间");
        return ordered::run(job, archives, output, progress);
    }
    if job.strategy.calibrated.is_some() {
        ensure!(resume.is_none(), "固定校准归档不支持增量续算");
        calibrated::validate(job)?;
        return calibrated::run_observed(
            job,
            &archives.join(job.data.archive.as_ref().unwrap()),
            output,
            progress,
            observe,
        );
    }
    let loaded = job.with_signals(archives)?;
    let job = loaded.as_ref();
    let plan = job.compile()?;
    let (total, rows) = source(job, archives)?;
    let cp = resume.map(|p| Checkpoint::load(p, job)).transpose()?;
    let (mut engine, prior_hash, mut settlements) = match cp {
        Some(cp) => (cp.engine, Some(cp.history), cp.settlements),
        None => (Engine::new(job, &plan), None, Settlements::default()),
    };
    if let Some(last) = engine.last {
        settlements.observe(last.visible(), &engine.account.stats);
    }
    let skip = engine.samples;
    ensure!(total >= skip, "续算输入短于原报告");
    progress(0, total)?;
    let stage = Staging::new(output)?;
    let dir = stage.path();
    let mut details = report::Details::new(dir, resume, job.data.trade_from.is_some())?;
    let mut from = 0;
    let mut digest = TapeHash::default();
    for (index, row) in rows.enumerate() {
        let bar = row?;
        let n = index as u64 + 1;
        if n == 1 {
            from = bar.ts;
        }
        digest.push(bar);
        if n.is_multiple_of(1024) {
            progress(n, total)?;
        }
        if n <= skip {
            if n == skip {
                ensure!(
                    Some(digest.hex()) == prior_hash && engine.last == Some(bar),
                    "历史行情已修订，拒绝复用检查点"
                );
            }
            continue;
        }
        let step = replay_step(&mut engine, job, &plan, bar)?;
        settlements.observe(bar.visible(), &engine.account.stats);
        if n.is_multiple_of(128) || n == total || !step.fills.is_empty() {
            observe(&step.point, &engine.account.stats);
        }
        details.push(n, step)?;
    }
    ensure!(engine.samples == total, "输入条数与清单不符");
    if let Some(id) = &job.data.archive {
        ensure!(
            digest.id(&job.instrument, job.data.interval_secs)? == *id,
            "行情内容与版本不匹配"
        );
    }
    details.finish(dir)?;
    let summary = Summary::new(job, &plan, &engine, from, digest.hex())?;
    seal(dir, job, &summary, engine, settlements)?;
    progress(total, total)?;
    stage.publish(output)?;
    Ok(summary)
}

// Batch and explicitly saved incremental reports share one immutable format.
fn seal(
    dir: &Path,
    job: &Job,
    summary: &Summary,
    engine: Engine,
    settlements: Settlements,
) -> Result<()> {
    let cp = Checkpoint {
        scope: scope(job)?,
        history: summary.tape_sha256.clone(),
        events: event_history(job, engine.last.context("缺少最终行情")?.visible())?,
        engine,
        settlements,
    };
    write_json(&dir.join("job.json"), job)?;
    write_json(&dir.join("summary.json"), summary)?;
    write_json(&dir.join("checkpoint.json"), &cp)?;
    report::manifest(dir, summary)?;
    Ok(())
}

type Tape<'a> = Box<dyn Iterator<Item = Result<Bar>> + Send + 'a>;

pub fn source<'a>(job: &'a Job, root: &Path) -> Result<(u64, Tape<'a>)> {
    let data = &job.data;
    if let Some(id) = &data.archive {
        let archive = archive::inspect(root, id)?;
        ensure!(
            archive.instrument == job.instrument && archive.interval_secs == data.interval_secs,
            "行情合约或采样间隔不匹配"
        );
        data.verify_boundary(archive.from)?;
        Ok((archive.rows, Box::new(archive::open(root, &archive)?)))
    } else {
        Ok((
            data.bars.len() as u64,
            Box::new(data.bars.iter().copied().map(Ok)),
        ))
    }
}
