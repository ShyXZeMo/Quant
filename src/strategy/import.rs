//! Allow-list migration. A partial conversion is never returned as a runnable strategy.
use super::*;
use crate::{config::Simulation, domain::decode};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Imported {
    pub strategy: Strategy,
    pub simulation: Option<Simulation>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    profile: Profile,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    id: String,
    name: String,
    rules: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Factors {
    format: String,
    contract: String,
    minutes: u32,
    timing: Timing,
    first: bool,
    hedge: bool,
    max_adds: u16,
    warmup: usize,
    clean_warmup: usize,
    leverage: u16,
    confirm_samples: Option<u32>,
    scores: Option<Scores>,
    allocation: Option<Allocation>,
    #[serde(default)]
    reductions: Vec<Reduction>,
    indicator_library: Vec<Indicator>,
    groups: Groups,
    risk: LegacyRisk,
    events: Option<super::events::FactorConfig>,
    replay: Replay,
    #[serde(default)]
    execution: Option<Execution>,
    #[serde(default)]
    percentage_budget: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allocation {
    pilot_pct: f64,
    reserve_risk_usdt: f64,
    pullback_pct: f64,
    deep_pullback_pct: Option<f64>,
    add_delay_secs: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRisk {
    size: String,
    max_notional_usdt: Option<f64>,
    long_share_pct: Option<f64>,
    take_long: Option<String>,
    take_short: Option<String>,
    take_roe_pct: Option<f64>,
    breakeven_pct: Option<f64>,
    trailing_points_pct: Option<f64>,
    max_holding_secs: Option<u32>,
    daily_loss_pct: Option<f64>,
    loss_limit: Option<u32>,
    #[serde(default)]
    cooldown_secs: u32,
    #[serde(default)]
    exit_on_opposite: bool,
    stop_long: String,
    stop_short: String,
    trailing: bool,
    activation: String,
    giveback: String,
    wick: String,
    tighten: Vec<Tighten>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    capital_usdt: f64,
    fee_per_side_pct: f64,
    slippage_per_side_pct: f64,
    spread_full_pct: f64,
    maintenance_pct: f64,
    #[serde(default)]
    start_month: Option<u32>,
    #[serde(default)]
    end_month: Option<u32>,
    #[serde(default)]
    normalized: bool,
}

/// Inspect the data that is actually present. A model label does not substitute
/// for its weights, feature history, or two independent prediction books.
fn decision_differences(rules: &Value) -> String {
    let model = &rules["model"];
    let modules = &model["execution_modules"];
    let mut notes = vec!["无法直接执行旧版决策配置。".to_string()];
    if let Some(library) = rules.get("indicator_library") {
        if model
            .get("indicator_library")
            .is_some_and(|other| other != library)
        {
            notes.push("两套 indicator_library 定义不一致，请先核对。".into());
        }
        match serde_json::from_value::<Vec<Indicator>>(library.clone())
            .map_err(anyhow::Error::from)
            .and_then(|defs| Library::compile(&defs).map(|lib| (defs.len(), lib.warmup())))
        {
            Ok((n, warmup)) => notes.push(format!(
                "可在指标库单独导入 {n} 个指标，预热参考 {warmup} 根。"
            )),
            Err(e) => notes.push(format!("指标定义不兼容，{e:#}。")),
        }
    }
    if modules.is_object() && modules.get("context").is_none() {
        notes.push(
            "历史校准需要独立的方向与基差分位、10 秒采样，以及延迟 15 秒的四路各 320 根行情。"
                .into(),
        );
        if rules["minutes"] != 15 || model["score_timing"] != "intrabar" {
            notes.push("主周期或信号时点超出旧校准的 15 分钟盘中范围。".into());
        }
        if modules["allocation"]["weighting"] == "model" {
            notes.push("模型缩量需要对应季度的价格模型版本和权重。".into());
        }
        if modules["protection"]["recovery"] == "on" {
            notes.push("恢复模型需要独立训练版本、原始和 T019 虚拟仓及分级保护回执。".into());
        }
        if modules["protection"]["tail"] == "on" {
            notes.push("尾仓保护与旧版退出时钟尚未等价验证。".into());
        }
    } else if modules.is_object() {
        notes.push("旧版分仓 context 的联动行情与退出规则需逐项核对。".into());
    }
    for (name, value) in [
        ("profile.rules", rules),
        ("model", model),
        ("execution_modules", modules),
    ] {
        if let Some(object) = value.as_object() {
            let fields = object
                .keys()
                .filter(|k| *k != "format")
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            notes.push(format!("{name} 未转换字段包括 {fields}。"));
        }
    }
    notes.join("\n")
}

pub fn import_strategy(bytes: &[u8]) -> Result<Imported> {
    let root: Value = decode(bytes)?;
    if root.get("strategy").is_some() {
        let item: Imported = decode(bytes)?;
        Plan::compile(&item.strategy)?;
        if let Some(simulation) = &item.simulation {
            simulation.validate()?;
        }
        ensure!(
            item.notes.len() <= 16 && item.notes.iter().all(|n| n.len() <= 1024),
            "导入说明超限"
        );
        return Ok(item);
    }
    if root["format"] == STRATEGY_FORMAT {
        let strategy = decode(bytes)?;
        Plan::compile(&strategy)?;
        return Ok(Imported {
            strategy,
            simulation: None,
            notes: vec![],
        });
    }
    ensure!(
        root["format"] == "gatequant.profile.v1",
        "未支持的策略版本 {}",
        root["format"]
    );
    if root["profile"]["rules"]["format"] == "gatequant.factors.v1"
        && root["profile"]["rules"]["qxs"].is_string()
    {
        ensure!(
            root.as_object().is_some_and(|m| m.len() == 2),
            "策略封装包含未知字段"
        );
        let p = &root["profile"];
        let symbol = p["rules"]["contract"].as_str().context("缺少合约")?;
        let (plan, cost) = crate::workbench::profile::compile(p, symbol, &Default::default())?;
        return Ok(Imported {
            strategy: plan.strategy,
            simulation: Some(cost),
            notes: vec![],
        });
    }
    let env: Envelope = decode(bytes)?;
    ensure!(env.format == "gatequant.profile.v1", "封装格式错误");
    let parsed = lower_rules(env.profile)?;
    Plan::compile(&parsed.strategy)?;
    Ok(parsed)
}

// Parse the editable profile without binding expressions from an inactive
// execution route. The workbench compiles the fully assembled strategy once.
pub(crate) fn lower_profile(p: Value) -> Result<Imported> {
    lower_rules(serde_json::from_value(p).context("策略字段无效")?)
}

fn lower_rules(Profile { id, name, rules }: Profile) -> Result<Imported> {
    if rules["format"] == "gatequant.decisions.v1" {
        bail!("{}", decision_differences(&rules));
    }
    let f: Factors = serde_json::from_value(rules).context("profile.rules")?;
    ensure!(
        f.format == "gatequant.factors.v1",
        "未支持的 rules.format {}",
        f.format
    );
    ensure!([5, 15, 30, 60].contains(&f.minutes), "旧版周期无效");
    let r = f.risk;
    let mut stages = Stages {
        max_adds: f.max_adds,
        reductions: f.reductions,
        ..Stages::default()
    };
    if let Some(a) = f.allocation {
        ensure!(
            f.max_adds == 1 + u16::from(a.deep_pullback_pct.is_some())
                && a.add_delay_secs > 0
                && a.pilot_pct < 100.,
            "预留追加需要 1 或 2 次同向加仓、首仓低于 100% 和有效的追加间隔"
        );
        stages.pilot_pct = a.pilot_pct;
        stages.reserve_risk_usdt = Some(a.reserve_risk_usdt);
        stages.add_delay_secs = a.add_delay_secs;
        stages.pullback_pct = Some(a.pullback_pct);
        stages.deep_pullback_pct = a.deep_pullback_pct;
    }
    let roe = r
        .take_roe_pct
        .map(|pct| -> Result<_> {
            ensure!(
                f.leverage > 0 && pct > 0. && r.take_long.is_none() && r.take_short.is_none(),
                "收益率止盈不能与方向止盈重复配置"
            );
            Ok((pct / f64::from(f.leverage)).to_string())
        })
        .transpose()?;
    let strategy = Strategy {
        format: STRATEGY_FORMAT.into(),
        id,
        name,
        symbol: f.contract,
        period_secs: f.minutes * 60,
        timing: f.timing,
        warmup: f.warmup,
        clean_warmup: f.clean_warmup,
        first: f.first,
        hedge: f.hedge,
        confirm_samples: f.confirm_samples.unwrap_or(1),
        indicators: f.indicator_library,
        references: vec![],
        groups: f.groups,
        leverage: f.leverage,
        sizing: Sizing::Expression { expression: r.size },
        risk: Risk {
            stop_long: Some(r.stop_long),
            stop_short: Some(r.stop_short),
            take_long: r.take_long.or_else(|| roe.clone()),
            take_short: r.take_short.or(roe),
            max_notional_usdt: r.max_notional_usdt,
            long_share_pct: r.long_share_pct,
            breakeven_pct: r.breakeven_pct,
            trailing_points_pct: r.trailing_points_pct,
            max_holding_secs: r.max_holding_secs,
            daily_loss_pct: r.daily_loss_pct,
            loss_limit: r.loss_limit,
            cooldown_secs: r.cooldown_secs,
            exit_on_opposite: r.exit_on_opposite,
            trailing: r.trailing.then_some(Trailing {
                activation: r.activation,
                giveback: r.giveback,
            }),
            wick: (!r.wick.trim().is_empty() && r.wick.trim() != "0").then_some(r.wick),
            tighten: r.tighten,
            ..Risk::default()
        },
        stages,
        execution: f.execution,
        percentage_budget: f.percentage_budget,
        calibrated: None,
        model: None,
        scores: f.scores,
        events: f.events.map(|e| e.compile()).transpose()?,
    };
    let replay = f.replay;
    let simulation = Simulation {
        capital: if replay.normalized {
            100.
        } else {
            replay.capital_usdt
        },
        fee_bps: replay.fee_per_side_pct * 100.,
        slippage_bps: replay.slippage_per_side_pct * 100.,
        spread_bps: replay.spread_full_pct * 100.,
        maintenance_bps: replay.maintenance_pct * 100.,
        max_fill_lots: None,
        latency_secs: 0,
    };
    simulation.validate()?;
    let mut notes = vec![
        "已转换因子、条件、百分比风控与模拟成本。合约步长、标记价和采样频率需要由行情输入指定。"
            .into(),
        "采用本引擎的可见时点、下一可成交开盘和持仓结算规则。旧版逐笔成交与历史收益尚未等价验证。"
            .into(),
    ];
    if let (Some(a), Some(b)) = (replay.start_month, replay.end_month) {
        ensure!(
            a <= b && [a, b].iter().all(|n| (1..=12).contains(&(n % 100))),
            "回测月份无效"
        );
        notes.push(format!("原研究区间 {a} 至 {b}，实际使用所选行情范围。"));
    }
    if !r.trailing {
        notes.push("原策略关闭了追踪，activation 与 giveback 没有生效。".into());
    }
    Ok(Imported {
        strategy,
        simulation: Some(simulation),
        notes,
    })
}
