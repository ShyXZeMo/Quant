//! Translate the model-independent combination editor into existing engine
//! primitives. Unknown options and switches requiring calibration are errors.
use crate::strategy::{Adaptive, AtrExits, Group, Imported, Risk, Row, Sizing, Stages};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

fn fields<'a>(v: &'a Value, section: &str, keys: &[&str]) -> Result<&'a Value> {
    let map = v
        .as_object()
        .with_context(|| format!("缺少分仓设置 {section}"))?;
    for name in map.keys() {
        ensure!(
            keys.contains(&name.as_str()),
            "未支持的分仓字段 {section}.{name}"
        );
    }
    Ok(v)
}
fn number(v: &Value, key: &str, min: f64, max: f64) -> Result<f64> {
    v[key]
        .as_f64()
        .filter(|n| (min..=max).contains(n))
        .with_context(|| format!("请核对分仓参数 {key}，范围 {min} 至 {max}"))
}
fn pct(v: &Value, key: &str) -> Result<Option<f64>> {
    v.get(key)
        .map(|_| number(v, key, 0.000001, 99.999999))
        .transpose()
}
fn distance(ctx: &Value, name: &str, base: String, fixed: Option<f64>) -> Result<String> {
    let mode = ctx
        .get(format!("{name}_mode"))
        .and_then(Value::as_str)
        .unwrap_or("limit");
    match (mode, fixed) {
        ("fixed", Some(value)) => Ok(value.to_string()),
        ("limit", Some(value)) => Ok(format!("MIN({base}, {value})")),
        ("limit", None) => Ok(base),
        _ => bail!("请核对 {name} 的固定距离和处理方式"),
    }
}
fn guard(target: &mut Group, formula: String) {
    let mut rows = vec![Row {
        formula: Some(formula),
        weight: 1.,
        group: None,
    }];
    if !target.rows.is_empty() {
        rows.push(Row {
            formula: None,
            group: Some(std::mem::take(target)),
            weight: 1.,
        });
    }
    *target = Group {
        rows,
        ..Default::default()
    };
}
fn direction(value: &Value) -> Result<&'static str> {
    Ok(match value.as_str() {
        Some("both") => "1",
        Some("long") => "side > 0",
        Some("short") => "side < 0",
        Some("off") => "0",
        _ => bail!("交易方向错误"),
    })
}
fn scene_filter(scene: &Value) -> Result<String> {
    fields(
        scene,
        "scene",
        &["metric", "trend_up", "trend_down", "range"],
    )?;
    let id = scene["metric"]
        .as_str()
        .filter(|s| crate::domain::valid_id(s))
        .context("缺少分仓场景指标")?;
    let mut tests = vec![];
    for (name, op) in [("trend_up", ">"), ("trend_down", "<"), ("range", "==")] {
        let allow = direction(&scene[name])?;
        tests.push(format!("((cur.{id} {op} 0) * ({allow}))"));
    }
    Ok(tests.join(" + "))
}

pub(super) fn apply(p: &Value, item: &mut Imported) -> Result<()> {
    let modules = fields(
        &p["execution_modules"],
        "execution_modules",
        &[
            "market",
            "entry",
            "allocation",
            "protection",
            "margin",
            "sizing",
            "context",
        ],
    )?;
    let ctx = fields(
        &modules["context"],
        "context",
        &[
            "contract",
            "reference",
            "cap",
            "atr_multiple",
            "atr_exits",
            "reward_risk",
            "scene",
            "hedge",
            "long_pct",
            "opposite",
            "breakeven_pct",
            "trailing_pct",
            "stop_pct",
            "take_pct",
            "stop_mode",
            "take_mode",
        ],
    )?;
    let market = fields(
        &modules["market"],
        "market",
        &[
            "direction",
            "filter",
            "flip",
            "percentile",
            "basis_flip",
            "relative_vol",
        ],
    )?;
    let entry = fields(&modules["entry"], "entry", &["entry", "confirm"])?;
    let alloc = fields(
        &modules["allocation"],
        "allocation",
        &[
            "pilot",
            "weighting",
            "addition",
            "pullback",
            "deep_pullback",
            "budget",
        ],
    )?;
    let protection = fields(
        &modules["protection"],
        "protection",
        &[
            "harvest",
            "same_bps",
            "reverse_bps",
            "recovery",
            "failure",
            "rescue",
            "reduce1",
            "reduce2",
            "reduce3",
            "weak",
            "trail",
            "tail",
        ],
    )?;
    let toggle = |key: &str| -> Result<bool> {
        match protection[key].as_str() {
            Some("on") => Ok(true),
            Some("off") => Ok(false),
            _ => bail!("请核对保护开关 {key}"),
        }
    };
    ensure!(
        matches!(entry["entry"].as_str(), Some("adaptive" | "direct"))
            && matches!(alloc["weighting"].as_str(), Some("model" | "fixed")),
        "分仓入场或缩量方式无效"
    );
    let advanced = ctx.get("atr_exits").is_some()
        || market["filter"] != "raw"
        || entry["entry"] != "direct"
        || entry["confirm"] != 0
        || alloc["weighting"] != "fixed"
        || ["harvest", "recovery", "rescue", "weak", "tail"]
            .iter()
            .any(|k| protection[*k] != "off");
    let s = &mut item.strategy;
    ensure!(ctx["contract"] == s.symbol, "分仓合约与策略不一致");
    ensure!(
        s.execution.as_ref().is_none_or(|e| e.lots.is_none()),
        "逐笔独立分仓与通用分仓不能同时使用"
    );
    let cap = number(ctx, "cap", 0.00000001, 1e12)?;
    let pilot = number(alloc, "pilot", 1., 100.)?;
    let budget = number(alloc, "budget", 0.00000001, 1e12)?;
    let add = match alloc["addition"].as_str() {
        Some("pilot") => false,
        // Reduced-size exceptions are evaluated after confirmation.
        Some("standard" | "low_vol" | "full_size" | "alert_score") => true,
        _ => bail!("未知追加方式"),
    };
    ensure!(!add || pilot < 100., "启用追加时首仓应小于 100%");
    let pullback = if add {
        Some(number(alloc, "pullback", 0.000001, 1.)? * 100.)
    } else {
        None
    };
    let deep_pullback_pct = alloc
        .get("deep_pullback")
        .map(|_| number(alloc, "deep_pullback", 0.000001, 1.).map(|v| v * 100.))
        .transpose()?;
    ensure!(
        deep_pullback_pct.is_none_or(|d| pullback.is_some_and(|first| first < d)),
        "第二次回踩须大于第一次，且必须启用追加"
    );
    let long = ctx
        .get("long_pct")
        .map(|_| number(ctx, "long_pct", 1., 99.))
        .transpose()?;
    // Historical plans expressed dual mode as a fixed long share.
    // A new shared plan has no artificial per-side ceiling.
    s.hedge = ctx
        .get("hedge")
        .map(|v| v.as_bool().context("持仓模式必须是布尔值"))
        .transpose()?
        .unwrap_or(long.is_some());
    ensure!(s.hedge || long.is_none(), "单向持仓不能设置多空比例");
    ensure!(
        !s.hedge || market["direction"] == "both",
        "双向分仓需要双向交易方向"
    );
    if market["direction"] != "both" {
        ensure!(market["direction"] != "off", "请至少选择一个交易方向");
        guard(
            &mut s.groups.market,
            direction(&market["direction"])?.into(),
        );
    }
    if let Some(scene) = ctx.get("scene") {
        guard(&mut s.groups.market, scene_filter(scene)?);
    }
    s.stages = Stages {
        pilot_pct: pilot,
        max_adds: u16::from(add) + u16::from(deep_pullback_pct.is_some()),
        deep_pullback_pct,
        add_delay_secs: if add { 60 } else { 0 },
        pullback_pct: pullback,
        reserve_risk_usdt: Some(budget),
        ..Stages::default()
    };
    s.sizing = if let Some(margin) = modules.get("margin") {
        fields(margin, "margin", &["pct", "initial_usdt"])?;
        let sim = item.simulation.as_mut().context("缺少分仓成本设置")?;
        sim.capital = number(margin, "initial_usdt", 0.01, 1e12)?;
        let pct = number(margin, "pct", 0.01, 100.)?;
        if let Some(sizing) = modules.get("sizing") {
            super::sizing(sizing)?
        } else {
            Sizing::Margin { pct }
        }
    } else {
        ensure!(
            modules.get("sizing").is_none(),
            "使用共享仓位算法需提供回测资金"
        );
        Sizing::Ratio { pct: 100. }
    };
    let atr = super::score::add(&mut s.indicators, "主周期 ATR".into(), "ATR(14)".into());
    let multiple = number(ctx, "atr_multiple", 0.01, 99.99)?;
    let bands = ctx
        .get("atr_exits")
        .map(|v| serde_json::from_value::<AtrExits>(v.clone()))
        .transpose()?;
    let reward = if bands.is_some() {
        ensure!(
            ctx.get("reward_risk").is_none(),
            "独立 ATR 目标不能叠加风险倍数"
        );
        None
    } else {
        Some(number(ctx, "reward_risk", 0.01, 99.99)?)
    };
    let fixed = |key: &str| -> Result<Option<f64>> {
        if p["rules"].is_object() {
            pct(ctx, &format!("{key}_pct"))
        } else {
            pct(&p["custom_position"], &format!("fixed_{key}_pct"))
        }
    };
    let raw = |n: f64| format!("100 * cur.{atr} * {n} / entry");
    let clamp = |s: String, [lo, hi]: [f64; 2]| format!("MIN({hi}, MAX({lo}, {s}))");
    let base = bands
        .as_ref()
        .map_or_else(|| raw(multiple), |a| clamp(raw(multiple), a.stop));
    let stop = distance(ctx, "stop", base, fixed("stop")?)?;
    let target = match &bands {
        Some(a) => clamp(raw(a.take_multiple), a.take),
        None => format!("({stop}) * {}", reward.context("缺少风险倍数")?),
    };
    let take = distance(ctx, "take", target, fixed("take")?)?;
    ensure!(
        ctx.get("opposite")
            .is_none_or(|o| o == "ignore" || o == "exit"),
        "反向信号处理错误"
    );
    if advanced {
        s.stages.adaptive = Some(Adaptive {
            reference: ctx["reference"].as_str().context("缺少参照合约")?.into(),
            filter: serde_json::from_value(market["filter"].clone())?,
            flip: number(market, "flip", 0., 1.)?,
            percentile: number(market, "percentile", 0., 1.)?,
            basis_flip: number(market, "basis_flip", 0., 1.)?,
            relative_vol: number(market, "relative_vol", 0.01, 5.)?,
            pullback: entry["entry"] == "adaptive",
            confirm: serde_json::from_value(entry["confirm"].clone())?,
            scale: alloc["weighting"] == "model",
            addition: serde_json::from_value(alloc["addition"].clone())?,
            harvest: if toggle("harvest")? {
                Some([
                    number(protection, "same_bps", 1., 200.)?,
                    number(protection, "reverse_bps", 1., 200.)?,
                ])
            } else {
                None
            },
            recovery: if toggle("recovery")? {
                Some(number(protection, "failure", 0.01, 0.99)?)
            } else {
                None
            },
            reductions: if toggle("rescue")? {
                Some([
                    number(protection, "reduce1", 1., 100.)?,
                    number(protection, "reduce2", 1., 100.)?,
                    number(protection, "reduce3", 1., 100.)?,
                ])
            } else {
                None
            },
            weak: toggle("weak")?,
            trail: number(protection, "trail", 0.01, 3.)?,
            tail: toggle("tail")?,
            atr_multiple: multiple,
            reward_risk: reward,
            atr_exits: bands,
            stop_pct: fixed("stop")?,
            take_pct: fixed("take")?,
            fixed_stop: ctx["stop_mode"] == "fixed",
            fixed_take: ctx["take_mode"] == "fixed",
        });
    }
    // The combination editor has its own stop/target controls. Original
    // formula stops remain in the draft for switching back to native mode.
    s.risk = Risk {
        max_notional_usdt: Some(cap),
        long_share_pct: long,
        stop_long: Some(stop.clone()),
        stop_short: Some(stop),
        take_long: Some(take.clone()),
        take_short: Some(take),
        wick: s.risk.wick.take(),
        max_holding_secs: s.risk.max_holding_secs,
        daily_loss_pct: s.risk.daily_loss_pct,
        loss_limit: s.risk.loss_limit,
        cooldown_secs: s.risk.cooldown_secs,
        exit_on_opposite: !s.hedge && ctx["opposite"] != "ignore",
        breakeven_pct: pct(ctx, "breakeven_pct")?,
        trailing_points_pct: pct(ctx, "trailing_pct")?,
        ..Risk::default()
    };
    Ok(())
}
