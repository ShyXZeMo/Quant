//! Export from the actual editable snapshot. Never trust stale source text
//! after a visual edit. Fall back to local definitions for changed factors.
use super::{FORMULAS, GROUPS, Indicator, MODULES, Pane, Parameters, TOP, compile, matched};
use crate::workbench::{calibrated, calibration, profile, replay::Settings};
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
    let mut saved = p.clone();
    let node = if calibrated::selected(p) {
        &mut saved
    } else {
        &mut saved["rules"]
    };
    let source = node.as_object_mut()?.remove("qxs")?;
    let source = source.as_str()?;
    let mut text = String::new();
    for line in source.lines() {
        if super::syntax::head(line.trim_start()).0 == "strategy" {
            writeln!(text, "strategy {} {}", p["id"].as_str()?, p["name"]).ok()?;
        } else {
            writeln!(text, "{line}").ok()?;
        }
    }
    let mut compiled = compile(&text, catalog, &Parameters::new()).ok()?;
    if equal(&compiled.profile, &saved) {
        return Some(text);
    }
    // The data picker and account settings can be edited independently of the
    // strategy. Update only these declarations. A formula, factor or execution
    // change must still use the snapshot renderer below.
    let mut changed = Vec::new();
    for key in [
        "data_sources",
        "aggregate_exchanges",
        "backfill_exchanges",
        "margin_mode",
        "bitget_margin_mode",
        "performance_risk",
    ] {
        if compiled.profile.get(key) == saved.get(key) {
            continue;
        }
        changed.push(key);
        let fields = compiled.profile.as_object_mut()?;
        if let Some(value) = saved.get(key) {
            fields.insert(key.to_owned(), value.clone());
        } else {
            fields.remove(key);
        }
    }
    if changed.is_empty() || !equal(&compiled.profile, &saved) {
        return None;
    }
    let patched = update_modules(&text, &saved, &changed)?;
    let verified = compile(&patched, catalog, &Parameters::new()).ok()?;
    equal(&verified.profile, &saved).then_some(patched)
}

fn update_modules(text: &str, saved: &Value, changed: &[&str]) -> Option<String> {
    use super::syntax::{assignment, head, lines};
    let mut keep = vec![true; text.lines().count()];
    for line in lines(text).ok()? {
        let (verb, tail) = head(&line.text);
        if !matches!(verb, "module" | "bind") {
            continue;
        }
        let (path, _) = assignment(tail).ok()?;
        let root = path.split('.').next()?;
        if changed.contains(&root) {
            // Do not erase a parameter binding or silently change its meaning.
            if verb == "bind" {
                return None;
            }
            keep.get_mut(line.n - 1..line.end)?.fill(false);
        }
    }
    let mut result = String::new();
    for (raw, keep) in text.lines().zip(keep) {
        if keep {
            writeln!(result, "{raw}").ok()?;
        }
    }
    for key in changed {
        if let Some(value) = saved.get(*key) {
            writeln!(result, "module {key} = {value}").ok()?;
        }
    }
    Some(result)
}

fn string(v: &Value) -> Result<&str> {
    v.as_str().context("缺少策略文本字段")
}

fn write_source(p: &Value, catalog: &[Indicator]) -> Result<String> {
    if calibrated::selected(p) {
        let mut out = format!(
            "qxs 1\nstrategy {} {}\narchive\n",
            string(&p["id"])?,
            p["name"]
        );
        super::stages::write_module(&mut out, "execution_modules", &p["execution_modules"], true)?;
        return Ok(out);
    }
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
    let size = if p["execution_modules"].is_object() {
        &p["execution_modules"]["sizing"]
    } else {
        &rules["sizing"]
    };
    let directive = super::POSITION.iter().find(|(_, k)| size["method"] == *k);
    for id in FORMULAS {
        if id == "size"
            && let Some((keyword, _)) = directive
        {
            writeln!(out, "{keyword} = {}", string(&size["expression"])?)?;
            continue;
        }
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
            && !(directive.is_some() && id == "sizing")
            && let Some(v) = rules.get(id)
        {
            writeln!(out, "module {id} = {v}")?;
        }
    }
    for id in TOP {
        if let Some(v) = p.get(id) {
            out.push('\n');
            if id == "execution_modules" && directive.is_some() {
                let mut stages = v.clone();
                stages
                    .as_object_mut()
                    .context("联动分仓模块无效")?
                    .remove("sizing");
                super::stages::write_module(&mut out, id, &stages, false)?;
            } else {
                super::stages::write_module(&mut out, id, v, false)?;
            }
        }
    }
    Ok(out)
}

fn fingerprint(p: &Value) -> Result<Value> {
    let body = if calibration::selected(p) {
        let c = calibration::compile(p)?;
        serde_json::to_value((
            &c.plan.strategy,
            c.profile,
            c.recipe,
            c.dataset,
            c.auto_update,
        ))?
    } else if calibrated::selected(p) {
        serde_json::to_value(calibrated::parse(p)?)?
    } else {
        let (plan, cost) =
            profile::compile(p, string(&p["rules"]["contract"])?, &Settings::default())?;
        serde_json::to_value((plan.strategy, cost))?
    };
    Ok(serde_json::json!([
        body,
        p["margin_mode"],
        p["bitget_margin_mode"],
        p["data_sources"],
        p["aggregate_exchanges"],
        p["backfill_exchanges"]
    ]))
}

pub fn render(profile: &Value, catalog: &[Indicator]) -> Result<String> {
    let p = profile.get("profile").unwrap_or(profile);
    if let Some(source) = restored(p, catalog) {
        return Ok(source);
    }
    let original = fingerprint(p)?;
    let run = |defs: &[Indicator]| -> Result<String> {
        let source = write_source(p, defs)?;
        let restored = compile(&source, catalog, &Parameters::new())?;
        ensure!(
            original == fingerprint(&restored.profile)?,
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
