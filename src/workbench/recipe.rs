//! Normalize editable score cards to the same rules as all other profiles.
//! Historical revisions and frozen runs are never rewritten. A conversion is
//! only adopted when the execution plan AND costs agree with the old compiler.
use super::{catalog::Catalog, profile, replay::Settings, score};
use crate::{domain::fingerprint, strategy::Sizing};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn symbol<'a>(p: &'a Value, fallback: &'a str) -> &'a str {
    p["rules"]["contract"]
        .as_str()
        .or_else(|| p["execution_modules"]["context"]["contract"].as_str())
        .unwrap_or(fallback)
}

fn convert(p: &Value, fallback: &str) -> Result<Value> {
    let symbol = symbol(p, fallback);
    let base = score::translate(p, symbol, None)?.strategy;
    let pos = &p["custom_position"];
    let mut risk = json!({"size":"100","stop_long":base.risk.stop_long,"stop_short":base.risk.stop_short,
        "trailing":false,"activation":"2","giveback":"50","wick":"0","tighten":[]});
    let mut result = json!({"id":p["id"],"name":p["name"]});
    let staged = p.get("execution_modules").is_some();
    if staged {
        let mut modules = p["execution_modules"].clone();
        for edge in ["stop", "take"] {
            if let Some(value) = pos.get(format!("fixed_{edge}_pct")) {
                modules["context"][format!("{edge}_pct")] = value.clone();
            }
        }
        result["execution_modules"] = modules;
    } else if base.risk.take_long.is_some() {
        if pos["fixed_take_pct"].is_number() {
            risk["take_long"] = json!(base.risk.take_long);
            risk["take_short"] = json!(base.risk.take_short);
        } else {
            risk["take_roe_pct"] = pos["take_roe_pct"].clone();
        }
    }
    let mut rules = json!({"format":"gatequant.factors.v1","contract":symbol,"minutes":base.period_secs/60,
        "timing":base.timing,"first":base.first,"hedge":p["execution_modules"]["context"]["hedge"]==true||p["execution_modules"]["context"]["long_pct"].is_number(),
        "warmup":base.warmup,"clean_warmup":base.clean_warmup,"max_adds":0,"leverage":base.leverage,
        "indicator_library":base.indicators,"scores":base.scores,"groups":base.groups,"risk":risk,
        "replay":{"capital_usdt":2000,"fee_per_side_pct":0.075,"slippage_per_side_pct":0.02,
            "spread_full_pct":0.02,"maintenance_pct":0.3}});
    if !staged {
        let mut size = json!(base.sizing);
        if matches!(base.sizing, Sizing::Historical { .. }) {
            size["method"] = json!("kelly");
        }
        rules["sizing"] = size;
    }
    if let Some(events) = p["decision_rules"].get("events").filter(|v| !v.is_null()) {
        rules["events"] = events.clone();
    }
    result["rules"] = rules;
    for key in [
        "data_sources",
        "aggregate_exchanges",
        "backfill_exchanges",
        "performance_risk",
        "components",
        "projection",
        "margin_mode",
        "bitget_margin_mode",
    ] {
        if let Some(value) = p.get(key) {
            result[key] = value.clone();
        }
    }
    if p["decay_action"].is_string() && result["performance_risk"]["decay_action"].is_null() {
        result["performance_risk"]["decay_action"] = p["decay_action"].clone();
    }
    // A leverage override can change a return-on-margin target, so verify it too.
    for leverage in [None, Some(if base.leverage == 1 { 2 } else { 1 })] {
        let settings = Settings {
            leverage,
            ..Settings::default()
        };
        let (old, sim) = profile::compile(p, symbol, &settings)?;
        let (new, cost) = profile::compile(&result, symbol, &settings)?;
        ensure!(
            serde_json::to_value((&old.strategy, &sim))?
                == serde_json::to_value((&new.strategy, &cost))?,
            "评分转换改变了执行条件，保留原版"
        );
    }
    Ok(result)
}

pub(super) fn normalize(p: &Value, fallback: &str) -> Result<Option<Value>> {
    if p["score_only"] != true
        || p["rules"].is_object()
        || p["a1_full"].is_object()
        || super::calibrated::selected(p)
        || super::calibration::selected(p)
        || p["id"] == "baseline"
    {
        return Ok(None);
    }
    Ok(Some(convert(p, fallback)?))
}

impl Catalog {
    pub(super) fn normalize(&mut self) {
        let fallback = self
            .options
            .get("paper_symbol")
            .and_then(Value::as_str)
            .unwrap_or("ETH_USDT");
        let mut changed = false;
        for row in self
            .profiles
            .iter_mut()
            .chain(&mut self.managed_profiles)
            .chain(&mut self.factor_profiles)
        {
            if let Ok(Some(unified)) = normalize(row, fallback) {
                *row = unified;
                changed = true;
            }
        }
        if let Ok(Some(unified)) = normalize(&self.active, fallback) {
            self.active = unified;
            changed = true;
            if let Ok(digest) = fingerprint(&self.active) {
                self.options
                    .insert("active_fingerprint".to_owned(), json!(digest));
            }
        }
        if changed {
            self.refresh();
        }
    }

    /// Group equivalent entries for selection only. Each original ID keeps
    /// its history, edits, direct URLs and running or paused task references.
    pub(crate) fn equivalents(&self) -> BTreeMap<String, String> {
        let mut representatives = BTreeMap::new();
        let mut duplicates = BTreeMap::new();
        for p in std::iter::once(&self.active)
            .filter(|p| p["id"].as_str().is_some_and(|id| self.find(id) == Some(*p)))
            .chain(&self.factor_profiles)
            .chain(&self.managed_profiles)
            .chain(&self.profiles)
        {
            let Some(id) = p["id"].as_str() else { continue };
            if id == "baseline" {
                continue;
            }
            if let Ok(key) = behavior(p) {
                let first = representatives.entry(key).or_insert(id);
                if *first != id {
                    duplicates.insert(id.to_owned(), first.to_string());
                }
            }
        }
        duplicates
    }
}

fn behavior(p: &Value) -> Result<String> {
    // Precise simulations also include workspace data, model policy and refresh
    // settings. Conservatively merge only exact copies for these profiles.
    if !p["rules"].is_object() || p.get("projection").is_some() {
        let mut copy = p.clone();
        let row = copy.as_object_mut().context("策略无效")?;
        row.remove("name");
        row.remove("id");
        return fingerprint(&copy);
    }
    let (mut plan, sim) = profile::compile(p, symbol(p, "ETH_USDT"), &Settings::default())?;
    plan.strategy.id.clear();
    plan.strategy.name.clear();
    fingerprint(&(
        plan.strategy,
        sim,
        profile::interest_markets(p, None)?,
        &p["margin_mode"],
        &p["bitget_margin_mode"],
        &p["rules"]["risk"]["take_roe_pct"],
        &p["rules"]["replay"]["start_month"],
        &p["rules"]["replay"]["end_month"],
    ))
}

#[cfg(test)]
mod tests;
