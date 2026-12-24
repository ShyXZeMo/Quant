//! Only the shared scorecard binds by name. A factor rule owns its exact
//! indicator definitions: different strategies can use different UT periods.
use super::catalog::{Catalog, LibraryUpdate};
use crate::{
    domain::{valid_id, valid_name},
    strategy::{Indicator, Library},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn refs<'a>(
    def: &'a Indicator,
    ids: &'a BTreeMap<String, &Indicator>,
) -> impl Iterator<Item = String> + 'a {
    def.expression
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .map(str::to_ascii_lowercase)
        .filter(|k| ids.contains_key(k))
}
fn index(defs: &[Indicator]) -> BTreeMap<String, &Indicator> {
    defs.iter()
        .map(|d| (d.id.to_ascii_lowercase(), d))
        .collect()
}

pub(super) fn replace(catalog: &mut Catalog, update: LibraryUpdate) -> Result<()> {
    let LibraryUpdate {
        indicator_catalog: defs,
        factor_groups: groups,
        renames,
    } = update;
    Library::compile(&defs)?;
    let before = index(&catalog.indicator_catalog);
    let after = index(&defs);
    let mut ids = BTreeSet::new();
    let mut assigned = BTreeSet::new();
    for group in &groups {
        ensure!(
            valid_id(&group.id)
                && group.id.len() <= 48
                && group.id.as_bytes()[0].is_ascii_alphabetic()
                && ids.insert(group.id.to_ascii_lowercase())
                && valid_name(&group.name)
                && group.name.chars().count() <= 64,
            "因子 ID 或名称无效或重复"
        );
        ensure!(
            matches!(
                group.kind.as_str(),
                "ut" | "stc" | "hull" | "macd" | "boll" | "ema" | "custom"
            ) && !group.outputs.is_empty(),
            "因子类型或输出无效"
        );
        for key in &group.outputs {
            let id = key.to_ascii_lowercase();
            ensure!(
                after.contains_key(&id) && assigned.insert(id),
                "因子输出不存在或重复"
            );
        }
    }
    ensure!(assigned.len() == defs.len(), "每个指标输出都须归属一个因子");
    let mut mapping = BTreeMap::new();
    for (from, to) in renames {
        let (a, b) = (from.to_ascii_lowercase(), to.to_ascii_lowercase());
        ensure!(
            before.contains_key(&a) && after.contains_key(&b) && mapping.insert(a, b).is_none(),
            "无效的指标改名"
        );
    }
    let rename = |key: &str| {
        let id = key.to_ascii_lowercase();
        mapping.get(&id).cloned().unwrap_or(id)
    };
    let mut targets = BTreeSet::new();
    for k in before
        .keys()
        .map(|s| rename(s))
        .filter(|k| after.contains_key(k))
    {
        ensure!(targets.insert(k), "多个指标不能改为相同 ID");
    }
    for profile in &mut catalog.profiles {
        let Some(rows) = profile["indicator_library"].as_array() else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let local: Vec<Indicator> = serde_json::from_value(json!(rows))?;
        let prior = index(&local);
        let deps: BTreeSet<_> = local.iter().flat_map(|d| refs(d, &prior)).collect();
        let mut stack: Vec<_> = prior
            .keys()
            .filter(|k| !deps.contains(*k))
            .map(|k| rename(k))
            .collect();
        for layer in ["direction_score", "regime_score"] {
            if let Some(factors) = profile
                .get_mut(layer)
                .and_then(|m| m.get_mut("factors"))
                .and_then(|f| f.as_array_mut())
            {
                for f in factors
                    .iter_mut()
                    .filter(|f| f["metric"] == "custom_indicator")
                {
                    let k = rename(f["metric_id"].as_str().context("指标引用无效")?);
                    let row = after
                        .get(&k)
                        .context("该指标正被评分策略引用，请先解除引用")?;
                    f["metric_id"] = json!(row.id);
                    stack.push(k);
                }
            }
        }
        let mut needed = BTreeSet::new();
        while let Some(key) = stack.pop() {
            let Some(d) = after.get(&key) else {
                anyhow::bail!("策略「{}」正在使用 {key}", profile["name"])
            };
            if needed.insert(key) {
                stack.extend(refs(d, &after));
            }
        }
        let subset: Vec<_> = local
            .iter()
            .map(|r| rename(&r.id))
            .chain(defs.iter().map(|r| r.id.to_ascii_lowercase()))
            .filter(|k| needed.remove(k))
            .map(|k| after[&k])
            .collect();
        profile["indicator_library"] = json!(subset);
    }
    catalog.indicator_catalog = defs;
    catalog.factor_groups = groups;
    Ok(())
}
