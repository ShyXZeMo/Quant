//! Model checkpoints and execution bundles have different identities. A
//! change in the user's capital, fee schedule or presentation need not rerun
//! signal generation. Source or decision changes always invalidate the cache.
use super::{
    Compiled, Research, compile,
    dataset::{self, Bundle, MARKET},
    home,
    stream::{self, Ledger},
};
use crate::{
    backtest::{Summary, calibrated},
    config::Job,
    domain::{decode, fingerprint},
    jobs::Preparation,
    learning::runner::{Cursor, Progress},
    storage::{Staging, Store, write_json},
    strategy::layers::Source,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub source: Source,
    pub state: String,
    pub progress: Progress,
}

pub(super) fn key(c: &Compiled, data: &Bundle) -> Result<String> {
    let mut spec = c.plan.strategy.clone();
    spec.id.clear();
    spec.name.clear();
    let m = &c.profile.execution_modules.context;
    fingerprint(&(
        "clock-v1",
        &data.hash,
        &spec,
        &c.recipe,
        m.lot_size,
        m.tick_size,
    ))
}
pub(super) fn link(from: &Path, to: &Path) -> Result<()> {
    if fs::hard_link(from, to).is_err() {
        let mut input = fs::File::open(from)?;
        let mut output = fs::File::create_new(to)?;
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
    }
    Ok(())
}

pub(super) fn publish(
    data: &Bundle,
    program: &mut Compiled,
    root: &Path,
    rows: &Ledger,
) -> Result<()> {
    store_tape(data, root, serde_json::to_vec(&rows.0)?, |digest, path| {
        let source = &mut program.profile.execution_modules.calibrated;
        source.archive = digest.to_owned();
        source.start = data.index.start;
        source.until = data.index.until;
        if let Some(dir) = path {
            calibrated::index_input(&program.profile, dir)?;
        }
        Ok(())
    })
}

pub(super) fn store_tape(
    data: &Bundle,
    root: &Path,
    bytes: Vec<u8>,
    index: impl FnOnce(&str, Option<&Path>) -> Result<()>,
) -> Result<()> {
    fs::create_dir_all(root)?;
    let mut files = std::collections::BTreeMap::new();
    for name in MARKET {
        files.insert(name, data.index.files[name].clone());
    }
    ensure!(bytes.len() <= 64 * 1024 * 1024, "决策记录超过可核验范围");
    files.insert("signals.json", dataset::hash(&bytes));
    let i = &data.index;
    let mut manifest = json!({"version":1,"venue":i.venue,"symbol":i.symbol,
        "interval":i.interval,"start":i.start,"until":i.until,"files":files});
    if let Some(width) = i.fallback_interval {
        manifest["fallback_interval"] = json!(width);
    }
    if let Some(width) = i.mark_interval {
        manifest["mark_interval"] = json!(width);
    }
    if !i.replacements.is_empty() {
        manifest["replacements_hash"] = json!(fingerprint(&i.replacements)?);
    }
    let manifest = serde_json::to_vec(&manifest)?;
    let digest = dataset::hash(&manifest);
    let dest = root.join(&digest);
    if calibrated::bundle_ready(&dest) {
        return index(&digest, None);
    }
    let stage = Staging::new(&dest)?;
    let path = stage.path();
    for name in MARKET {
        link(&data.path.join(name), &path.join(name))?;
    }
    fs::write(path.join("manifest.json"), manifest)?;
    fs::write(path.join("signals.json"), bytes)?;
    index(&digest, Some(path))?;
    if let Err(e) = stage.publish(&dest)
        && !calibrated::bundle_ready(&dest)
    {
        return Err(e);
    }
    Ok(())
}

pub(super) fn build(
    data: &Bundle,
    c: &mut Compiled,
    cache: &Path,
    root: &Path,
    p: &Preparation,
) -> Result<Stamp> {
    let key = key(c, data)?;
    let folder = cache.join(&key);
    fs::create_dir_all(cache)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache.join(format!("{key}.lock")))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    if folder.try_exists()? {
        let stamp: Stamp = decode(&home::read(&folder.join("status.json"), 16384)?)?;
        ensure!(
            stamp.source.start == data.index.start
                && stamp.source.until == data.index.until
                && stamp.source.inputs == c.profile.execution_modules.calibrated.inputs
                && stamp.source.archive.len() == 64
                && stamp.source.archive.bytes().all(|x| x.is_ascii_hexdigit()),
            "校准记录版本不一致"
        );
        let dest = root.join(&stamp.source.archive);
        if !calibrated::bundle_ready(&dest) {
            let rows = decode(&home::read(&folder.join("signals.json"), 64 * 1024 * 1024)?)?;
            publish(data, c, root, &Ledger(rows))?;
            ensure!(
                c.profile.execution_modules.calibrated.archive == stamp.source.archive,
                "缓存决策指纹不一致"
            );
        } else {
            c.profile.execution_modules.calibrated = stamp.source.clone();
        }
        p.scanned(stamp.progress.samples, 0);
        return Ok(stamp);
    }
    let market = data.read(c)?;
    let sources = market.sources();
    let m = &c.profile.execution_modules.context;
    let pipeline = c
        .recipe
        .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?;
    let mut state = Cursor::new(&pipeline)?;
    let mut ledger = Ledger::default();
    p.phase("loading");
    stream::scan(
        data,
        &pipeline,
        &sources,
        &mut state,
        &mut ledger,
        &mut |n| {
            p.scanned(0, n);
            Ok(())
        },
    )?;
    let done = Ledger(ledger.complete(&state, pipeline.exits.price, data.index.until));
    let bytes = serde_json::to_vec(&state)?;
    let stage = Staging::new(&folder)?;
    fs::write(stage.path().join("state.json"), &bytes)?;
    p.phase("writing");
    publish(data, c, root, &done)?;
    let source = c.profile.execution_modules.calibrated.clone();
    link(
        &root.join(&source.archive).join("signals.json"),
        &stage.path().join("signals.json"),
    )?;
    let stamp = Stamp {
        source,
        state: dataset::hash(&bytes),
        progress: state.progress,
    };
    write_json(&stage.path().join("status.json"), &stamp)?;
    stage.publish(&folder)?;
    Ok(stamp)
}

pub(crate) async fn prepare(
    db: &Store,
    ws: &str,
    run: &Research,
    progress: &Preparation,
) -> Result<Job> {
    let local = home::root(db, ws)?;
    let root = super::super::calibrated::root(db, ws);
    let signal_cache = local.join("cache");
    let run = run.clone();
    let progress = progress.clone();
    let mut c = compile(&run.profile)?;
    let original = Bundle::workspace(&local, &c)?;
    ensure!(
        run.source == format!("derived-{}", original.hash),
        "行情或模型在排队时已更新，请按新版本重新提交"
    );
    let data = if run.signal_source.is_some() {
        let cache = super::super::history::cache::Cache::workspace(db, ws)
            .await?
            .with_backfill(crate::market::sources::Backfill::from_profile(
                &run.profile,
            )?);
        super::historical::download(&run, &local, original, &mut c, &progress, &cache).await?
    } else {
        original
    };
    tokio::task::spawn_blocking(move || {
        let runtime = if run.signal_source.is_some() {
            // Public historical observations contain candles only. Keep the
            // requested clock on Research and settle strictly on those candles.
            crate::market::policy::Runtime {
                evaluation: crate::market::policy::Evaluation::Close,
                matching: crate::market::policy::Matching::Bars,
            }
        } else {
            run.playback.map(|p| p.runtime).unwrap_or_default()
        };
        let data = super::resample::prepare(
            data,
            &mut c,
            &local,
            run.sample_seconds,
            runtime.evaluation,
            &progress,
        )?;
        // A public download has already counted each requested sample.
        // Do not double the UI count when replaying the same observations.
        if run.signal_source.is_some() {
            progress.activity(
                "计算策略信号",
                0,
                ((run.until - run.from) / i64::from(run.sample_seconds)) as u64,
            );
        }
        let _stamp = build(&data, &mut c, &signal_cache, &root, &progress)?;
        progress.phase("writing");
        super::super::calibrated::overrides(&mut c.profile, &run.research_settings)?;
        let dynamic = runtime.evaluation.intrabar()
            || runtime.matching == crate::market::policy::Matching::Bars
            || (run.runtime.is_some() && !c.profile.execution_modules.costs.allow_open_fallback);
        calibrated::timed_snapshot(
            &c.profile,
            run.from,
            run.until,
            dynamic.then_some(runtime),
            &data.index.replacements,
        )
    })
    .await?
}

/// CLI and server use the same compiler, checkpoint and settlement adapter.
pub fn offline(
    profile: &Value,
    input: &Path,
    output: &Path,
    start: Option<i64>,
    end: Option<i64>,
) -> Result<Summary> {
    let mut c = compile(profile)?;
    let data = Bundle::open(input, &c)?;
    let cache: PathBuf = input.join("cache");
    let root = cache.join("signals");
    let stamp = build(
        &data,
        &mut c,
        &cache.join("state"),
        &root,
        &Preparation::default(),
    )?;
    let src = &stamp.source;
    let job = calibrated::snapshot(
        &c.profile,
        start.unwrap_or(src.start),
        end.unwrap_or(src.until),
    )?;
    eprintln!(
        "校准完成 · {} 条行情 · {} 次信号 · {} 次入场",
        stamp.progress.samples, stamp.progress.signals, stamp.progress.accepted
    );
    calibrated::run(&job, &root.join(&src.archive), output, |_, _| Ok(())).context("精细撮合回测")
}
