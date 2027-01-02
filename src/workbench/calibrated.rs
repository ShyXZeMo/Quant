//! Immutable signal archives are scoped to a workspace. They never fall back
//! to public bars, the example feed, a model-free template or a trading venue.
use super::replay::{Research, Settings, input_stamp, readable};
use crate::{backtest::calibrated, config::Job, storage::Store, strategy::layers::Profile};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::PathBuf;

pub(crate) const SOURCE: &str = "calibrated";

pub(crate) fn selected(p: &Value) -> bool {
    p["execution_modules"].get("calibrated").is_some()
}

pub(crate) fn parse(p: &Value) -> Result<Profile> {
    let profile = Profile::from_editable(p)?;
    profile.validate()?;
    Ok(profile)
}

pub(crate) fn root(db: &Store, workspace: &str) -> PathBuf {
    db.workspace(workspace).join("signals")
}

pub(crate) fn resolve(run: &mut Research, all: bool, now: i64) -> Result<()> {
    let p = parse(&run.profile)?;
    let cfg = &p.execution_modules;
    let m = &cfg.context;
    let a = &cfg.calibrated;
    ensure!(
        !run.rolling_snapshot,
        "校准指令使用固定归档，不能自动追踪新行情"
    );
    ensure!(
        run.symbol == m.contract && run.exchange == m.venue,
        "校准归档仅对应 {} {}",
        m.venue,
        m.contract
    );
    ensure!(
        run.sample_seconds == m.interval,
        "请使用校准归档的 {} 秒周期",
        m.interval
    );
    run.source = SOURCE.to_owned();
    if all {
        run.from = a.start;
        run.until = run.until.min(a.until).min(now) / i64::from(m.interval) * i64::from(m.interval);
        run.start = input_stamp(run.from)?;
        run.end = input_stamp(run.until)?;
    }
    ensure!(
        run.from >= a.start && run.until <= a.until && run.from < run.until && run.until <= now,
        "校准信号仅覆盖 {} 至 {}，请调整时间或选择全部历史",
        readable(a.start),
        readable(a.until)
    );
    run.calibrated_job()?.context("校准策略缺少快照")?;
    Ok(())
}

pub(crate) fn overrides(p: &mut Profile, settings: &Settings) -> Result<()> {
    let cfg = &mut p.execution_modules;
    ensure!(
        settings.basis_id.is_none() && settings.fixed_notional_usdt.is_none(),
        "校准分仓不能使用其他报告作为仓位依据或强制固定名义金额"
    );
    if let Some(capital) = settings.initial_usdt {
        cfg.costs.simulation.capital = capital;
    }
    if let Some(leverage) = settings.leverage {
        cfg.context.leverage = leverage;
    }
    if let Some(cap) = settings.max_notional_usdt {
        let ceiling = cfg.sizing()?.cap;
        if cap == 0. && ceiling.is_none() {
            // Explicit acknowledgement of the configured no-ceiling mode.
            // A zero can never clear a strategy limit.
            return Ok(());
        }
        ensure!(
            cap > 0. && ceiling.is_none_or(|v| cap <= v),
            "名义金额必须为正数且不能超过策略上限"
        );
        cfg.context.cap = cap;
        if let Some(module) = &mut cfg.allocation.principal {
            module.notional = crate::strategy::layers::NotionalLimit::Fixed;
        }
    }
    cfg.sizing()?;
    Ok(())
}

impl Research {
    pub(crate) fn calibrated_job(&self) -> Result<Option<Job>> {
        if !selected(&self.profile) {
            ensure!(self.source != SOURCE, "归档来源与策略不一致");
            return Ok(None);
        }
        let mut p = parse(&self.profile)?;
        let m = &p.execution_modules.context;
        ensure!(
            self.source == SOURCE
                && m.venue == self.exchange
                && m.contract == self.symbol
                && m.interval == self.sample_seconds,
            "校准归档的行情来源、交易所、合约或周期不符"
        );
        overrides(&mut p, &self.research_settings)?;
        calibrated::snapshot(&p, self.from, self.until).map(Some)
    }
}

#[derive(Default, Clone, Debug, serde::Serialize)]
pub(super) struct Breakdown {
    pub prints: u64,
    pub fallback: u64,
    pub limits: u64,
    pub maintenance: u64,
}

/// Match the exact settlement to the native fill stream in order. A trade
/// can span many reductions. Only its last receipt owns the settled P&L.
pub(super) fn breakdown(
    dir: &std::path::Path,
    rows: &mut [Value],
    truncated: bool,
) -> Result<Breakdown> {
    use serde::Deserialize;
    use serde_json::json;
    use std::io::{BufRead, BufReader};
    #[derive(Deserialize)]
    struct Settlement {
        trade: Trade,
        funding: f64,
        net: f64,
        open_lots: i64,
    }
    #[derive(Deserialize)]
    struct Trade {
        id: i64,
        legs: Vec<Leg>,
    }
    #[derive(Deserialize)]
    struct Leg {
        at: f64,
        change: i64,
        fallback: bool,
        reason: crate::engine::Reason,
    }
    let mut stats = Breakdown::default();
    let mut cursor = 0;
    for line in BufReader::new(std::fs::File::open(dir.join("execution.jsonl"))?).lines() {
        let s: Settlement = serde_json::from_str(&line?)?;
        for (i, leg) in s.trade.legs.iter().enumerate() {
            match leg.reason {
                crate::engine::Reason::NetTarget => stats.limits += 1,
                crate::engine::Reason::Maintenance => stats.maintenance += 1,
                _ if leg.fallback => stats.fallback += 1,
                _ => stats.prints += 1,
            }
            if let Some(row) = rows.get_mut(cursor) {
                ensure!(
                    row["ts"] == leg.at as i64
                        && matches!(row["action"].as_str(), Some("open" | "add"))
                            == (leg.change > 0),
                    "校准流水与成交时点或方向不一致"
                );
                row["fallback"] = json!(leg.fallback);
                row["receipt_at"] = json!(leg.at);
                row["instruction_id"] = json!(s.trade.id);
                if s.open_lots == 0 && i + 1 == s.trade.legs.len() {
                    ensure!(row["action"] == "close", "校准结算缺少平仓回执");
                    row["pnl"] = json!(s.net);
                    row["funding"] = json!(s.funding);
                }
            }
            cursor += 1;
        }
    }
    ensure!(
        cursor == rows.len() || truncated && cursor > rows.len(),
        "校准流水与成交数量不一致"
    );
    Ok(stats)
}
