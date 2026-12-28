use super::*;

#[test]
fn all_templates_use_the_same_editable_rules_without_changing_plans() -> Result<()> {
    let before = super::super::presets::original();
    let mut current = before.clone();
    current.normalize();
    for old in before
        .factor_profiles
        .iter()
        .chain(&before.managed_profiles)
    {
        let id = old["id"].as_str().unwrap();
        let p = current.find(id).unwrap();
        assert!(p["rules"]["groups"].is_object(), "{id}");
        assert!(p.get("decision_rules").is_none());
        assert!(p.get("custom_position").is_none());
        let symbol = symbol(p, "ETH_USDT");
        for leverage in [None, Some(5), Some(125)] {
            let settings = Settings {
                leverage,
                ..Default::default()
            };
            let (a, x) = profile::compile(old, symbol, &settings)?;
            let (b, y) = profile::compile(p, symbol, &settings)?;
            assert_eq!(json!((a.strategy, x)), json!((b.strategy, y)), "{id}");
        }
    }
    let upgraded = current.find("ETH-A1").unwrap();
    assert!(upgraded["rules"]["scores"]["regime"].is_object());
    assert!(upgraded["rules"]["scores"]["direction"].is_object());
    let mut again = current.clone();
    again.normalize();
    assert_eq!(json!(current), json!(again));
    Ok(())
}

#[test]
fn toggle_modules_in_place_and_collapse_identical_copies_only() -> Result<()> {
    let mut c = Catalog::default();
    c.normalize();
    let mut p = c.find("ETH-A1").unwrap().clone();
    p.as_object_mut().unwrap().remove("execution_modules");
    c.put(p.clone(), false)?;
    let rules = &mut p["rules"];
    rules["allocation"] = json!({"pilot_pct":20,"reserve_risk_usdt":1,"pullback_pct":0.4,"deep_pullback_pct":0.8,"add_delay_secs":60});
    rules["max_adds"] = json!(2);
    rules["confirm_samples"] = json!(2);
    rules["risk"]["take_long"] = json!("3");
    rules["risk"]["take_short"] = json!("4");
    rules["reductions"] = json!([{"when":"gain > 1.4","pct":25}]);
    c.put(p.clone(), false)?;
    let s = profile::compile(&p, "ETH_USDT", &Default::default())?
        .0
        .strategy;
    assert!(s.scores.is_some() && s.stages.adaptive.is_none());
    assert_eq!(s.stages.max_adds, 2);
    assert_eq!(s.confirm_samples, 2);
    assert_eq!(s.stages.reductions.len(), 1);
    p["id"] = json!("copy");
    p["name"] = json!("duplicate");
    c.put(p.clone(), true)?;
    assert_eq!(c.equivalents().len(), 1);
    p["margin_mode"] = json!("crossed");
    c.put(p.clone(), false)?;
    assert!(c.equivalents().is_empty());
    p["rules"]["scores"]["regime"] = Value::Null;
    assert!(c.put(p.clone(), false).is_err(), "missing score dependency");
    p["rules"]["groups"]["market"]["rows"] = json!([]);
    c.put(p, false)?;
    Ok(())
}

#[test]
fn old_score_card_without_allocation_retains_dynamic_targets() -> Result<()> {
    let mut old = super::super::presets::original()
        .find("ETH-A1")
        .unwrap()
        .clone();
    old.as_object_mut().unwrap().remove("execution_modules");
    let new = convert(&old, "BTC_USDT")?;
    assert_eq!(
        new["rules"]["risk"]["take_roe_pct"],
        old["custom_position"]["take_roe_pct"]
    );
    for lev in [2, 5, 20, 200] {
        let settings = Settings {
            leverage: Some(lev),
            ..Default::default()
        };
        let a = profile::compile(&old, "BTC_USDT", &settings)?.0;
        let b = profile::compile(&new, "BTC_USDT", &settings)?.0;
        assert_eq!(json!(a.strategy), json!(b.strategy));
    }
    Ok(())
}

#[test]
fn only_bind_formulas_from_the_selected_route() -> Result<()> {
    let mut c = Catalog::default();
    c.normalize();
    let mut profile = c.find("ETH-A1").unwrap().clone();
    let normal = profile::compile(&profile, "ETH_USDT", &Settings::default())?.0;
    profile["rules"]["risk"]["stop_long"] = json!("prev.unused");
    let staged = profile::compile(&profile, "ETH_USDT", &Settings::default())?.0;
    assert_eq!(json!(normal.strategy), json!(staged.strategy));
    profile.as_object_mut().unwrap().remove("execution_modules");
    assert!(profile::compile(&profile, "ETH_USDT", &Settings::default()).is_err());
    Ok(())
}
