use quantxzemo::strategy::{Indicator, Library, Mode, Plan, import_strategy};
use serde_json::Value;

#[test]
fn factors_have_no_name_dependency() {
    let raw = include_bytes!("fixtures/eth-a3-1-factors.json");
    let converted = import_strategy(raw).unwrap();
    assert_eq!(converted.simulation.unwrap().fee_bps, 7.5);
    let mut strategy = converted.strategy;
    strategy.id = "other".into();
    strategy.name = "我的公式".into();
    let p = Plan::compile(&strategy).unwrap();
    assert_eq!(p.periods, vec![3600]);
    assert_eq!(p.warmup_secs, 310 * 900);
    assert_eq!(strategy.groups.long.mode, Mode::All);
    assert_eq!(strategy.groups.short.rows.len(), 2);
    assert_eq!(p.tighten.len(), 2);
    let mut invalid: Value = serde_json::from_slice(raw).unwrap();
    invalid["profile"]["rules"]["ignored_field"] = true.into();
    let error = import_strategy(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
    assert!(format!("{error:#}").contains("ignored_field"));
}

#[test]
fn calibration_cannot_be_silently_substituted() {
    let raw = include_bytes!("fixtures/eth-a1-margin-200.json");
    let profile: Value = serde_json::from_slice(raw).unwrap();
    let indicators: Vec<Indicator> =
        serde_json::from_value(profile["profile"]["rules"]["indicator_library"].clone()).unwrap();
    assert_eq!(Library::compile(&indicators).unwrap().warmup(), 156);
    let err = import_strategy(raw).unwrap_err().to_string();
    for detail in [
        "execution_modules",
        "4 个指标",
        "156 根",
        "320 根",
        "价格模型",
        "尾仓",
        "10 秒",
        "15 秒",
        "T019",
        "恢复模型",
        "保护",
    ] {
        assert!(err.contains(detail), "{detail}");
    }
    let mut changed = profile;
    let rules = &mut changed["profile"]["rules"];
    rules["model"]["execution_modules"]["protection"]["recovery"] = "off".into();
    rules["minutes"] = 5.into();
    rules["indicator_library"][0]["expression"] = "UNSUPPORTED(c)".into();
    let err = import_strategy(&serde_json::to_vec(&changed).unwrap())
        .unwrap_err()
        .to_string();
    assert!(!err.contains("恢复模型"));
    assert!(err.contains("指标定义不兼容"));
    assert!(err.contains("定义不一致"));
    assert!(err.contains("超出旧校准"));
}
