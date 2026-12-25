//! Convert the workbench's score cards into the native series/condition plan.
//! Presentation and input names stay in the saved profile, not in the hot loop.
use crate::{config::Simulation, strategy::*};
use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde_json::Value;

fn num(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .context("缺少有效评分数值")
}
fn list(value: &Value) -> Result<&[Value]> {
    value.as_array().map(Vec::as_slice).context("缺少评分条目")
}
fn parse<T: DeserializeOwned>(value: &Value) -> Result<T> {
    serde_json::from_value(value.clone()).context("评分配置格式无效")
}
fn number(value: &Value, default: u64) -> Result<u64> {
    let n = if value.is_null() {
        default
    } else {
        value.as_u64().context("指标周期须为整数")?
    };
    ensure!((1..=10000).contains(&n), "评分周期超出范围");
    Ok(n)
}
fn mapping(f: &Value) -> Result<Mapping> {
    Ok(match f["scoring"].as_str().unwrap_or("bands") {
        "formula" | "formula_unbounded" => Mapping::Function {
            expression: parse(&f["score_formula"])?,
            bounded: f["scoring"] == "formula",
        },
        "linear" => Mapping::Linear {
            points: list(&f["points"])?
                .iter()
                .map(|v| Ok((num(&v["value"])?, num(&v["score"])?)))
                .collect::<Result<_>>()?,
        },
        "bands" | "band" => {
            let (first, rest) = list(&f["bands"])?.split_first().context("分档规则为空")?;
            ensure!(first["min"].is_null(), "首个分档应不设下限");
            Mapping::Bands {
                base: num(&first["score"])?,
                cuts: rest
                    .iter()
                    .map(|v| Ok((num(&v["min"])?, num(&v["score"])?)))
                    .collect::<Result<_>>()?,
            }
        }
        other => bail!("暂不支持此评分映射 {other}"),
    })
}
fn series(f: &Value, profile: &Value) -> Result<String> {
    let n = number(&f["period"], 14)?;
    let high = format!("REF(HHV(high,{n}),1)");
    let low = format!("REF(LLV(low,{n}),1)");
    let vol = format!("volume / REF(SMA(volume,{n}),1)");
    Ok(match f["metric"].as_str().context("评分指标缺失")? {
        "atr_bps" => "10000 * ATR(14) / close".into(),
        "rsi14" => "RSI(14)".into(),
        "ema_gap_bps" => format!("10000 * (close / EMA(close,{n}) - 1)"),
        "volume_ratio" => vol,
        "volume_breakout" => format!("((close>{high}) - (close<{low})) * ({vol})"),
        "range_position" => format!("100 * (close-{low}) / ({high}-{low})"),
        "ema_trend" => {
            let params = if f["ema_parameters"].is_object() {
                &f["ema_parameters"]
            } else {
                &profile["regime_config"]
            };
            let fast = number(&params["fast_ema"], 50)?;
            let slow = number(&params["slow_ema"], 200)?;
            let back = number(&params["slope_lookback"], 3)?;
            let a = format!("EMA(close,{fast})");
            let b = format!("EMA(close,{slow})");
            format!("({a}>{b})*({a}>REF({a},{back}))-({a}<{b})*({a}<REF({a},{back}))")
        }
        "boll_position" => {
            let width = num(&f["deviations"])?;
            ensure!(width > 0., "布林宽度无效");
            format!("50 + 50*(close-SMA(close,{n}))/({width}*STD(close,{n}))")
        }
        other => bail!("评分指标 {other} 需要独立的历史输入，请使用因子库中的可计算输出"),
    })
}
pub(super) fn add(defs: &mut Vec<Indicator>, name: String, expression: String) -> String {
    if let Some(found) = defs.iter().find(|d| d.expression == expression) {
        return found.id.clone();
    }
    let mut i = defs.len();
    while defs
        .iter()
        .any(|d| d.id.eq_ignore_ascii_case(&format!("qx_metric_{i}")))
    {
        i += 1;
    }
    let id = format!("qx_metric_{i}");
    defs.push(Indicator {
        id: id.clone(),
        name,
        expression,
        pane: Pane::Separate,
    });
    id
}
fn layer(p: &Value, defs: &mut Vec<Indicator>, regime: bool) -> Result<Layer> {
    let (layer, up, down) = if regime {
        (&p["regime_score"], "up_threshold", "down_threshold")
    } else {
        (&p["direction_score"], "long_threshold", "short_threshold")
    };
    let mut components = vec![];
    for f in list(&layer["factors"])? {
        let name: String = parse(&f["name"])?;
        let weight = num(&f["weight"])?;
        if weight == 0. {
            continue;
        }
        let output = if f["metric"] == "custom_indicator" {
            parse(&f["metric_id"])?
        } else {
            add(
                defs,
                name.clone(),
                series(f, p).with_context(|| name.clone())?,
            )
        };
        let mut periods = vec![];
        if let Some(items) = f["sample_minutes"].as_array().filter(|a| !a.is_empty()) {
            for m in items {
                let minutes = number(m, 5)?;
                let val = &f["sample_weights"][minutes.to_string()];
                let w = if val.is_null() { 1. } else { num(val)? };
                periods.push(((minutes * 60) as u32, w));
            }
        } else {
            periods.push((300, 1.));
        }
        components.push(Component {
            name,
            output,
            weight,
            periods,
            mapping: mapping(f)?,
        });
    }
    Ok(Layer {
        upper: num(&layer[up])?,
        lower: num(&layer[down])?,
        components,
    })
}
fn size(pos: &Value) -> Result<Sizing> {
    if let Some(s) = pos.get("sizing").filter(|v| v.is_object()) {
        return super::sizing(s);
    }
    if let Some(v) = pos["fixed_notional_usdt"].as_f64() {
        return Ok(Sizing::Fixed { notional_usdt: v });
    }
    if pos["kelly"]["mode"] == "forecast" {
        let k = &pos["kelly"];
        let fraction = num(&k["fraction"])?;
        return if let Some(win_rate_pct) = k["win_rate_pct"].as_f64() {
            Ok(Sizing::Kelly {
                fraction,
                win_rate_pct,
                reward_risk: num(&k["reward_risk"])?,
            })
        } else {
            Ok(Sizing::Historical {
                fraction,
                min_trades: number(&k["min_trades"], 30)? as usize,
            })
        };
    }
    Ok(Sizing::Ratio {
        pct: num(&pos["slider_pct"])?,
    })
}
fn market_gate(p: &Value, g: &mut Groups) -> Result<()> {
    let mut guards = vec![];
    for (scene, trend) in [("range", 0), ("trend_up", 1), ("trend_down", -1)] {
        let allowed = match p["score_directions"][scene].as_str().unwrap_or("both") {
            "off" => continue,
            "long" => "side > 0",
            "short" => "side < 0",
            "both" => "1",
            _ => bail!("无效市场方向 {scene}"),
        };
        guards.push(format!("((trend == {trend}) * ({allowed}))"));
    }
    ensure!(!guards.is_empty(), "各市场方向均已关闭");
    let mut rows = vec![Row {
        formula: Some(guards.join(" + ")),
        group: None,
        weight: 1.,
    }];
    let filters = &p["market_filters"];
    if let Some(f) = filters["max_atr_fraction"].as_f64() {
        rows.push(Row {
            formula: Some(format!("atr_pct <= {}", f * 100.)),
            group: None,
            weight: 1.,
        });
    }
    if !g.market.rows.is_empty() {
        rows.push(Row {
            formula: None,
            group: Some(std::mem::take(&mut g.market)),
            weight: 1.,
        });
    }
    g.market = Group {
        rows,
        ..Group::default()
    };
    Ok(())
}

pub fn translate(p: &Value, symbol: &str, leverage: Option<u16>) -> Result<Imported> {
    ensure!(
        p["score_only"] == true && p["direction_score"].is_object(),
        "请选择可执行的评分或公式策略"
    );
    ensure!(
        !p["entry_factors"].as_array().is_some_and(|v| !v.is_empty())
            && !p["boll_factors"].as_array().is_some_and(|v| !v.is_empty())
            && [
                "min_probability",
                "min_direction_probability",
                "min_net_bps"
            ]
            .iter()
            .all(|k| p[k].is_null()),
        "策略仍需额外的准入因子或校准结果，不能跳过"
    );
    for field in [
        "btc_shock_fraction",
        "max_opposing_flow",
        "max_spread_bps",
        "min_depth_usdt",
    ] {
        ensure!(
            p["market_filters"][field].is_null(),
            "{field} 需要相应逐笔或联动行情"
        );
    }
    for field in ["btc_shock", "price_shift", "entry_risk_probability"] {
        ensure!(
            p["builtin_factors"][field].is_null() || p["builtin_factors"][field] == "off",
            "额外准入过滤 {field} 缺少可核验的历史输入"
        );
    }
    ensure!(
        p["event_policy"].is_null() || p["event_policy"] == "off",
        "此评分策略需要历史事件输入"
    );
    let rules = &p["decision_rules"];
    let mut defs: Vec<Indicator> = parse(&p["indicator_library"])?;
    if let Some(other) = rules.get("indicator_library") {
        ensure!(
            other == &p["indicator_library"],
            "评分和条件组使用的指标库不一致"
        );
    }
    let direction = layer(p, &mut defs, false)?;
    let regime = layer(p, &mut defs, true)?;
    let atr = add(
        &mut defs,
        "5 分钟 ATR 占比".into(),
        "100 * ATR(14) / close".into(),
    );
    let mut groups = if rules["groups"].is_object() {
        parse(&rules["groups"])?
    } else {
        let entry = |expr: &str| Group {
            rows: vec![Row {
                formula: Some(expr.into()),
                group: None,
                weight: 1.,
            }],
            ..Group::default()
        };
        Groups {
            long: entry("direction > 0"),
            short: entry("direction < 0"),
            ..Groups::default()
        }
    };
    market_gate(p, &mut groups)?;
    let pos = &p["custom_position"];
    let leverage = leverage.unwrap_or(parse(&pos["leverage"])?);
    ensure!(leverage > 0, "杠杆无效");
    let stop = if let Some(fixed) = pos["fixed_stop_pct"].as_f64() {
        fixed.to_string()
    } else {
        format!("atr_pct * {}", num(&pos["atr_multiple"])?)
    };
    let take = pos["fixed_take_pct"]
        .as_f64()
        .or_else(|| {
            pos["take_roe_pct"]
                .as_f64()
                .map(|f| f / f64::from(leverage))
        })
        .filter(|n| *n > 0.)
        .map(|x| x.to_string());
    let minutes = number(&rules["minutes"], 5)? as u32;
    let strategy = Strategy {
        format: STRATEGY_FORMAT.into(),
        id: parse(&p["id"])?,
        name: parse(&p["name"])?,
        symbol: symbol.into(),
        period_secs: 60 * minutes,
        timing: parse(&p["score_timing"])?,
        warmup: 0,
        clean_warmup: 0,
        first: true,
        hedge: false,
        confirm_samples: 1,
        indicators: defs,
        references: vec![],
        groups,
        leverage,
        sizing: if p["execution_modules"]["context"].is_object() {
            Sizing::Ratio { pct: 100. }
        } else {
            size(pos)?
        },
        risk: Risk {
            stop_long: Some(stop.clone()),
            stop_short: Some(stop),
            take_long: take.clone(),
            take_short: take,
            exit_on_opposite: false,
            ..Risk::default()
        },
        stages: Stages::default(),
        model: None,
        events: rules
            .get("events")
            .filter(|v| !v.is_null())
            .map(|v| -> Result<_> { parse::<crate::strategy::events::FactorConfig>(v)?.compile() })
            .transpose()?,
        scores: Some(Scores {
            direction: Some(direction),
            regime: Some(regime),
            atr: Some(atr),
        }),
        execution: None,
        percentage_budget: false,
        calibrated: None,
    };
    Ok(Imported {
        strategy,
        simulation: Some(Simulation {
            capital: 2000.,
            fee_bps: 7.5,
            slippage_bps: 2.,
            spread_bps: 2.,
            maintenance_bps: 30.,
            max_fill_lots: None,
            latency_secs: 0,
        }),
        notes: vec![],
    })
}
