//! QXS is the authoring format. Only compiled, self-contained plans reach the
//! runtime. The old workbench file also serves as an immutable migration fixture.
use super::{catalog::Catalog, library};
use crate::{domain::fingerprint, strategy::script};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SOURCES: &[(&str, &str)] = &[
    ("A3-1", include_str!("../../config/strategies/A3-1.qxs")),
    ("D2-1", include_str!("../../config/strategies/D2-1.qxs")),
    ("D2-L", include_str!("../../config/strategies/D2-L.qxs")),
    ("D2-PB", include_str!("../../config/strategies/D2-PB.qxs")),
    ("D2-SQ", include_str!("../../config/strategies/D2-SQ.qxs")),
    ("UT-A1", include_str!("../../config/strategies/UT-A1.qxs")),
    ("UT-A2", include_str!("../../config/strategies/UT-A2.qxs")),
    ("UT-B25", include_str!("../../config/strategies/UT-B25.qxs")),
    ("UT-H16", include_str!("../../config/strategies/UT-H16.qxs")),
    ("UT-P24", include_str!("../../config/strategies/UT-P24.qxs")),
    ("UT-R1", include_str!("../../config/strategies/UT-R1.qxs")),
    ("UT-R2", include_str!("../../config/strategies/UT-R2.qxs")),
    ("UT-S1", include_str!("../../config/strategies/UT-S1.qxs")),
    ("ETH-A1", include_str!("../../config/strategies/ETH-A1.qxs")),
    (
        "HS-OI-BTC-N",
        include_str!("../../config/strategies/HS-OI-BTC-N.qxs"),
    ),
    (
        "HS-OI-ETH-N",
        include_str!("../../config/strategies/HS-OI-ETH-N.qxs"),
    ),
];

pub(super) fn original() -> Catalog {
    serde_json::from_str(include_str!("../../config/workbench.json")).expect("packaged workbench")
}

pub(super) fn build() -> Result<Catalog> {
    let mut c = original();
    library::factory(&mut c)?;
    c.factor_profiles.clear();
    c.managed_profiles.clear();
    let mut ids = BTreeSet::new();
    for &(id, source) in SOURCES {
        let draft = script::compile(source, &c.indicator_catalog, &Default::default())
            .with_context(|| format!("内置策略 {id}"))?
            .profile;
        ensure!(
            draft["id"] == id && ids.insert(id),
            "内置策略文件名与 ID 不一致或重复 {id}"
        );
        if draft.get("execution_modules").is_some() {
            c.managed_profiles.push(draft)
        } else {
            c.factor_profiles.push(draft)
        }
    }
    let active = c.active["id"].as_str().context("内置默认策略缺少 ID")?;
    c.active = c.find(active).context("内置默认策略缺失")?.clone();
    c.options
        .insert("active_fingerprint".into(), json!(fingerprint(&c.active)?));
    c.refresh();
    Ok(c)
}

/// Preserve comments, parameter ranges and functions only when both the
/// editable snapshot and the currently available library are identical.
pub(super) fn original_source(c: &Catalog, p: &Value) -> Option<&'static str> {
    let (_, source) = SOURCES.iter().find(|(id, _)| p["id"] == *id)?;
    let draft = script::compile(source, &c.indicator_catalog, &Default::default()).ok()?;
    script::equal(&draft.profile, p).then_some(*source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{profile, replay::Settings};
    #[test]
    fn all_legacy_templates_compile_to_the_identical_orders_and_costs() -> Result<()> {
        let before = original();
        let current = build()?;
        for p in before
            .factor_profiles
            .iter()
            .chain(&before.managed_profiles)
        {
            let id = p["id"].as_str().unwrap();
            let after = current.find(id).unwrap();
            let source = original_source(&current, after).unwrap();
            assert!(
                source.contains("use ")
                    && !source
                        .lines()
                        .any(|s| s.starts_with("let ") || s.starts_with("plot ")),
                "{id}"
            );
            let symbol = after["rules"]["contract"].as_str().unwrap();
            for leverage in [None, Some(5), Some(125)] {
                let settings = Settings {
                    leverage,
                    ..Default::default()
                };
                let (a, x) = profile::compile(p, symbol, &settings)?;
                let (b, y) = profile::compile(after, symbol, &settings)?;
                assert_eq!(json!((a.strategy, x)), json!((b.strategy, y)), "{id}");
            }
        }
        Ok(())
    }
}
