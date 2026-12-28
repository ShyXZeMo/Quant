//! Export from the actual editable snapshot. Never trust stale source text
//! after a visual edit. Fall back to local definitions for changed factors.
use super::{FORMULAS, GROUPS, Indicator, MODULES, Pane, Parameters, TOP, compile, matched};
use crate::workbench::{profile, replay::Settings};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::fmt::Write;

pub(super) fn effective(source: &str, inputs: &[super::Input]) -> String {
    let mut out = String::new();
    for line in source.lines() {
        let text = line.trim_start();
        let (keyword, tail) = super::syntax::head(text);
        if keyword == "input"
            && let Some((decl, raw)) = tail.split_once('=')
        {
            let name = super::syntax::head(decl.trim()).1;
            if let Some(input) = inputs
                .iter()
                .find(|p| p.name == name && p.default != p.value)
            {
                let rest = raw
                    .trim_start()
                    .trim_start_matches(|c: char| !c.is_whitespace() && c != '#' && c != '/');
                let prefix = &line[..line.len() - raw.trim_start().len()];
                let _ = writeln!(out, "{prefix}{}{rest}", input.value);
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub(crate) fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x == y
                || (x.is_f64() != y.is_f64()
                    && x.as_f64().is_some_and(|v| v.abs() < 9_007_199_254_740_992.)
                    && x.as_f64() == y.as_f64())
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| equal(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| equal(v, w))
        }
        _ => a == b,
    }
}

fn restored(p: &Value, catalog: &[Indicator]) -> Option<String> {
    let source = p["rules"]["qxs"].as_str()?;
    let mut saved = p.clone();
    saved["rules"].as_object_mut()?.remove("qxs");
    let mut text = String::new();
    for line in source.lines() {
        if super::syntax::head(line.trim_start()).0 == "strategy" {
            writeln!(text, "strategy {} {}", p["id"].as_str()?, p["name"]).ok()?;
        } else {
            writeln!(text, "{line}").ok()?;
        }
    }
    let compiled = compile(&text, catalog, &Parameters::new()).ok()?;
    equal(&compiled.profile, &saved).then_some(text)
}

fn string(v: &Value) -> Result<&str> {
    v.as_str().context("缺少策略文本字段")
}

fn write_source(p: &Value, catalog: &[Indicator]) -> Result<String> {
    let rules = &p["rules"];
    ensure!(
        rules["format"] == "gatequant.factors.v1",
        "仅可将可编辑因子策略导出为 QXS"
    );
    let mut out = format!(
        "qxs 1\nstrategy {} {}\nsymbol {}\nperiod {}m\n",
        string(&p["id"])?,
        p["name"],
        string(&rules["contract"])?,
        rules["minutes"]
    );
    writeln!(out, "set timing = {}", string(&rules["timing"])?)?;
    for k in [
        "first",
        "hedge",
        "leverage",
        "max_adds",
        "warmup",
        "clean_warmup",
        "confirm_samples",
        "percentage_budget",
    ] {
        if let Some(v) = rules.get(k) {
            writeln!(out, "set {k} = {v}")?;
        }
    }
    let defs: Vec<Indicator> = serde_json::from_value(rules["indicator_library"].clone())?;
    let imports = matched(&defs, catalog);
    out.push('\n');
    for d in defs {
        if let Some(src) = imports.get(&d.id) {
            write!(out, "use {}", src.id)?;
            if d.id != src.id {
                write!(out, " as {}", d.id)?;
            }
            if d.pane != src.pane {
                write!(
                    out,
                    " {}",
                    if d.pane == Pane::Price {
                        "price"
                    } else {
                        "separate"
                    }
                )?;
            }
            if d.name != src.name {
                write!(out, " {}", serde_json::to_string(&d.name)?)?;
            }
            out.push('\n');
        } else {
            let keyword = if d.pane == Pane::Price { "plot" } else { "let" };
            writeln!(
                out,
                "{keyword} {} {} = {}",
                d.id,
                serde_json::to_string(&d.name)?,
                d.expression
            )?;
        }
    }
    out.push('\n');
    for id in GROUPS {
        let g = &rules["groups"][id];
        let Some(rows) = g["rows"].as_array() else {
            continue;
        };
        if rows.iter().any(|r| !r["formula"].is_string()) {
            writeln!(out, "group {id} = {g}")?;
            continue;
        }
        let threshold = g["threshold"].as_f64().unwrap_or(1.);
        if g["mode"] != "all" || threshold != 1. {
            writeln!(out, "group {id} {} {threshold}", string(&g["mode"])?)?;
        }
        for row in rows {
            let w = row["weight"].as_f64().unwrap_or(1.);
            let weight = if w == 1. {
                String::new()
            } else {
                format!(" {w}")
            };
            writeln!(out, "{id}{weight} = {}", string(&row["formula"])?)?;
        }
    }
    out.push('\n');
    let risk = &rules["risk"];
    for id in FORMULAS {
        if let Some(s) = risk[id].as_str() {
            writeln!(out, "{id} = {s}")?;
        }
    }
    for (k, v) in risk.as_object().context("缺少风控设置")? {
        if k != "tighten" && !FORMULAS.contains(&k.as_str()) {
            writeln!(out, "set risk.{k} = {v}")?;
        }
    }
    if let Some(items) = risk["tighten"].as_array() {
        for r in items {
            writeln!(
                out,
                "tighten {} => {}",
                string(&r["when"])?,
                string(&r["limit"])?
            )?
        }
    }
    if let Some(rows) = rules["reductions"].as_array() {
        for row in rows {
            writeln!(out, "reduce {} => {}", string(&row["when"])?, row["pct"])?
        }
    }
    out.push('\n');
    for (k, v) in rules["replay"].as_object().context("缺少回测成本")? {
        writeln!(out, "set replay.{k} = {v}")?;
    }
    for id in MODULES {
        if id != "reductions"
            && let Some(v) = rules.get(id)
        {
            writeln!(out, "module {id} = {v}")?;
        }
    }
    for id in TOP {
        if let Some(v) = p.get(id) {
            writeln!(out, "module {id} = {v}")?;
        }
    }
    Ok(out)
}

pub fn render(profile: &Value, catalog: &[Indicator]) -> Result<String> {
    let p = profile.get("profile").unwrap_or(profile);
    if let Some(source) = restored(p, catalog) {
        return Ok(source);
    }
    let symbol = string(&p["rules"]["contract"])?;
    let settings = Settings::default();
    let (original, cost) = profile::compile(p, symbol, &settings)?;
    let original = serde_json::to_value((original.strategy, cost))?;
    let run = |defs: &[Indicator]| -> Result<String> {
        let source = write_source(p, defs)?;
        let restored = compile(&source, catalog, &Parameters::new())?;
        let (plan, sim) = profile::compile(&restored.profile, symbol, &settings)?;
        ensure!(
            original == serde_json::to_value((plan.strategy, sim))?,
            "脚本往返校验改变执行计划或成本，已取消导出"
        );
        Ok(source)
    };
    match run(catalog) {
        Ok(source) => Ok(source),
        Err(_) if !catalog.is_empty() => run(&[]),
        Err(e) => Err(e),
    }
}
