//! The same immutable research queue and reports as bar-based jobs. The adapter
//! feeds visible signals, prints, marks and settlements to the layered policy.
mod account;
mod broker;
mod chronological;
mod input;
pub(crate) use input::{
    Chart, PARTS, Tape, bundle_hashes, bundle_ready, decision_hash, prices, verified_tail,
};
pub(crate) fn index_input(profile: &Profile, path: &Path) -> Result<usize> {
    profile.validate()?;
    let (tape, rows) = input::open(path, &profile.execution_modules, || Ok(()))?;
    tape.bars.save_index(
        &path.join("bars.index"),
        &profile.execution_modules.calibrated.archive,
    )?;
    Ok(rows.len())
}
mod journal;
mod series;
pub(crate) use series::Series;
mod session;
#[cfg(test)]
mod stream_audit;

use super::Summary;
use crate::engine::layered::path::History;
use crate::{
    config::{JOB_FORMAT, Job},
    engine::layered::Decisions,
    storage::Staging,
    strategy::{self, layers::Profile},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use session::Session;
use std::path::Path;

pub fn snapshot(profile: &Profile, from: i64, until: i64) -> Result<Job> {
    timed_snapshot(profile, from, until, None, &[])
}
pub(crate) fn timed_snapshot(
    profile: &Profile,
    from: i64,
    until: i64,
    runtime: Option<crate::market::policy::Runtime>,
    replacements: &[crate::market::archive::Replacement],
) -> Result<Job> {
    profile.validate()?;
    let cfg = &profile.execution_modules;
    let market = &cfg.context;
    let s = &cfg.calibrated;
    let step = i64::from(market.interval);
    ensure!(
        from >= s.start
            && until <= s.until
            && from < until
            && from % step == 0
            && until % step == 0,
        "选定时间不在校准归档范围内或未对齐采样周期"
    );
    for r in replacements {
        ensure!(
            r.exchange != market.venue
                && r.exchange.parse::<crate::exchange::venue::Venue>().is_ok()
                && crate::exchange::venue::symbol_ok(&r.symbol)
                && matches!(r.step, 10 | 60 | 300)
                && r.from > 0
                && r.to > r.from
                && r.to <= until
                && r.from % i64::from(r.step) == 0
                && r.to % i64::from(r.step) == 0
                && (r.to - r.from) as u64 / u64::from(r.step) == r.rows,
            "公开行情补源记录与回测不符"
        );
    }
    let limit = cfg.sizing()?.cap;
    // The calibrated policy is the sole order source. No synthetic fixed
    // notional for a policy with a collateral-based ceiling.
    let sizing = match limit {
        Some(cap) => json!({"method":"fixed","notional_usdt":cap}),
        None => json!({"method":"expression","expression":"0"}),
    };
    let spec = serde_json::from_value(json!({
        "format":strategy::STRATEGY_FORMAT,"id":profile.id,"name":profile.name,
        "symbol":market.contract,"period_secs":market.interval,"timing":"close",
        "leverage":market.leverage,"hedge":cfg.hedge,"groups":{},"sizing":sizing,
        "risk":{"max_notional_usdt":limit},
        "calibrated":{"policy":cfg,"until":until,"runtime":runtime}
    }))?;
    let data = serde_json::from_value(json!({
        "version":"calibrated.v1","interval_secs":market.interval,
        "trade_from":from,"archive":s.archive,"replacements":replacements
    }))?;
    Ok(Job {
        format: JOB_FORMAT.into(),
        instrument: market.instrument(),
        strategy: spec,
        simulation: cfg.costs.simulation.clone(),
        data,
        basis: None,
    })
}

pub fn validate(job: &Job) -> Result<u64> {
    let start = job.data.trade_from.context("缺少回测起点")?;
    let a = &job.strategy;
    let bound = a.calibrated.as_ref().context("未选择校准策略")?;
    let profile = Profile {
        id: a.id.clone(),
        name: a.name.clone(),
        execution_modules: bound.policy.clone(),
    };
    let rebuilt = timed_snapshot(
        &profile,
        start,
        bound.until,
        bound.runtime,
        &job.data.replacements,
    )?;
    ensure!(
        serde_json::to_value(job)? == serde_json::to_value(rebuilt)?,
        "校准策略和任务快照不一致"
    );
    Ok(((bound.until - start) / i64::from(job.data.interval_secs)) as u64)
}

pub fn run(
    job: &Job,
    dir: &Path,
    output: &Path,
    progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<Summary> {
    run_observed(job, dir, output, progress, None)
}

pub(super) fn run_observed(
    job: &Job,
    dir: &Path,
    output: &Path,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
    observe: super::Observe,
) -> Result<Summary> {
    let total = validate(job)?;
    let start = job.data.trade_from.unwrap();
    let bound = job.strategy.calibrated.as_ref().unwrap();
    let cfg = &bound.policy;
    let d = Decisions::new(cfg)?;
    let (tape, rows) = input::open(dir, cfg, || progress(0, total))?;
    let provenance = (!job.data.replacements.is_empty())
        .then(|| crate::domain::fingerprint(&job.data.replacements))
        .transpose()?;
    ensure!(
        tape.replacements_hash == provenance,
        "补源记录与行情归档指纹不匹配"
    );
    let stage = Staging::new(output)?;
    let report = stage.path();
    if cfg.hedge || bound.runtime.is_some() {
        let summary =
            chronological::run(job, report, d, tape, rows, |n| progress(n, total), observe)?;
        progress(total, total)?;
        stage.publish(output)?;
        return Ok(summary);
    }
    let b = account::Balance::new(
        job.simulation.capital,
        job.simulation.maintenance_bps * 1e-4 + d.fee,
        d.lot,
    );
    let journal = journal::Journal::open(report, observe)?;
    let mut session = Session {
        d,
        tape,
        journal,
        account: b,
        until: bound.until as f64,
        cursor: 0,
        last: 0.,
        basis: 0.,
    };
    let mut history = History::default();
    let mut displayed = session.tape.bars.upper(start as f64)?;
    for (i, row) in rows.iter().enumerate() {
        let when = row.entry.at;
        if when < start as f64 {
            continue;
        }
        if when >= session.until || session.last >= session.until || session.account.cash <= 0. {
            break;
        }
        session
            .journal
            .through(&mut session.tape, &mut displayed, when)?;
        progress(((when as i64 - start) / session.tape.step) as u64, total)?;
        // An incoming signal interrupts a deferred exit. Never hand the next
        // observation or its features to the strategy.
        let next = rows
            .get(i + 1)
            .map_or(session.until, |r| r.entry.at.min(session.until));
        session
            .process(row, next, &mut history)
            .with_context(|| format!("校准指令 {} 回放失败", row.entry.id))?;
    }
    session
        .journal
        .through(&mut session.tape, &mut displayed, session.until)?;
    let bars = &mut session.tape.bars;
    let samples = bars.upper(session.until)? - bars.upper(start as f64)?;
    let close = bars.known(session.until)?[1];
    let mark = session.tape.marks.known(session.until)?[1];
    let point = session
        .account
        .point(session.until, mark, close, session.basis);
    let summary = session.journal.finish(
        report,
        job,
        point,
        start,
        samples as u64,
        session.account.drawdown,
    )?;
    progress(total, total)?;
    stage.publish(output)?;
    Ok(summary)
}
