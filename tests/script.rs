use quantxzemo::{
    strategy::{
        Library, Pane,
        script::{self, Parameters},
    },
    workbench::catalog::Catalog,
};
use serde_json::json;

const DEMO: &str = r#"qxs 1
strategy SAMPLE "组合 #1 // 保留注释符"
symbol BTC_USDT
period 15m
input int window = 8 range 3 48
input bool enabled = true
input float exposure = 5 range 0.5 50
fn change_by(raw,interval) = raw - raw[interval]
fn positive(raw) = change_by(raw,1)>0
use macd_hist as momentum
use ema20 as line price "趋势 = 快线"
let impulse = positive(momentum) && enabled
state balance = -1 -> IF(impulse,SELF+1,0)
plot slow = SMA(close, window)
group long count 2
long = impulse
long = balance >= 2
long = CROSS(line,slow)
short = CROSSUNDER(line,slow) && C < line
exit_long = gain >= 3
exit_short = gain >= 3
size = exposure
stop_long = 1
stop_short = 1
take_long = 4
take_short = 4
set risk.cooldown_secs = 120
set replay.capital_usdt = 2000
"#;

#[test]
fn script_lowers_to_a_portable_plan_with_pinned_dependencies() -> anyhow::Result<()> {
    let mut catalog = Catalog::default();
    let overrides = Parameters::from([("WINDOW".to_owned(), json!(12))]);
    let s = script::compile(DEMO, &catalog.indicator_catalog, &overrides)?;
    assert_eq!(s.inputs.len(), 3);
    assert_eq!(s.inputs[0].value, json!(12));
    assert_eq!(s.profile["name"], "组合 #1 // 保留注释符");
    let native = s.native()?;
    let defs = &native.strategy.indicators;
    assert_eq!(defs[0].id, "macd_line");
    assert!(defs.iter().any(|d| d.id == "macd_signal"));
    assert!(!defs.iter().any(|d| d.id == "macd_hist"));
    assert!(
        defs.iter()
            .any(|d| d.id == "line" && d.name == "趋势 = 快线" && d.pane == Pane::Price)
    );
    assert!(
        defs.iter()
            .any(|d| d.id == "slow" && d.expression.contains("12"))
    );
    assert_eq!(native.simulation.unwrap().capital, 2000.);
    assert!(!Library::compile(defs)?.uses_open_interest());
    catalog.put(s.profile.clone(), true)?;
    let recovered = catalog.script_for(&s.document())?;
    assert!(
        recovered.contains("use macd_hist as momentum"),
        "{recovered}"
    );
    let t = script::compile(&recovered, &catalog.indicator_catalog, &Parameters::new())?;
    assert_eq!(
        serde_json::to_value(t.native()?)?,
        serde_json::to_value(s.native()?)?
    );
    catalog
        .indicator_catalog
        .iter_mut()
        .find(|r| r.id == "ema20")
        .unwrap()
        .expression = "EMA(c,19)".into();
    let local = catalog.script_for(&s.document())?;
    assert!(local.contains("plot line "));
    assert_eq!(
        serde_json::to_value(
            script::compile(&local, &catalog.indicator_catalog, &Parameters::new())?.native()?
        )?,
        serde_json::to_value(s.native()?)?
    );
    Ok(())
}

#[test]
fn constants_are_distinct_from_parameters_and_runtime_names() -> anyhow::Result<()> {
    let text = "qxs 1\nstrategy LOCAL\nsymbol BTC_USDT\nperiod 15m\ninput int stride = 7\nconst slow = stride * 2\nconst warm = MAX(slow, 24)\nset warmup = warm + 1\nlet trend = EMA(C, slow)\nlong = C > trend\nstop_long = ABS(runtime.entry - trend) / runtime.entry * 100\n";
    let plan = script::compile(text, &[], &Parameters::new())?;
    assert_eq!(plan.inputs.len(), 1);
    assert_eq!(plan.profile["rules"]["warmup"], 25);
    assert!(
        plan.profile["rules"]["groups"]["long"]["rows"][0]["formula"]
            .as_str()
            .unwrap()
            .contains("cur.trend")
    );
    assert!(script::compile(text, &[], &Parameters::from([("slow".into(), json!(21))])).is_err());
    assert!(
        script::compile(
            &text.replace("stride * 2", "close"),
            &[],
            &Parameters::new()
        )
        .is_err()
    );
    assert!(
        script::compile(
            &text.replace("stride * 2", "slow + 1"),
            &[],
            &Parameters::new()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn factory_copies_report_pinned_outputs_without_making_them_live_dependencies() {
    let c = Catalog::default();
    let refs = c.options["indicator_snapshots"]["st_side10"]
        .as_array()
        .unwrap();
    assert!(refs.iter().any(|u| u["profile_id"] == "HS-OI-BTC-N"));
    assert!(refs.iter().any(|u| u["profile_id"] == "HS-OI-ETH-N"));
    assert!(c.options["indicator_usage"]["st_side10"].is_null());
}

#[test]
fn derived_constants_constraints_and_precise_diagnostics() -> anyhow::Result<()> {
    let source = "qxs 1\nstrategy DERIVED\nsymbol BTC_USDT\nperiod 15m\ninput int n = 12 range 2 200\nrequire n * 2 <= 120\nlet edge = EMA(c, n * 2)\nlong = c > edge\nlong = low < edge\nstop_long = 2\n";
    let parameters = Parameters::from([("n".to_owned(), json!(14))]);
    let c = script::compile(source, &[], &parameters)?.editable(source)?;
    assert!(
        c.profile["rules"]["qxs"]
            .as_str()
            .unwrap()
            .contains("n = 14 range 2 200")
    );
    assert!(c.inspection.warmup_bars >= 28);
    for (before, after, line) in [
        ("n * 2 <= 120", "n * 2 <= 20", 6),
        ("n * 2 <= 120", "IF(0, c, 1)", 6),
        ("n * 2 <= 120", "n / 0", 6),
        ("EMA(c, n * 2)", "EMA(typo, n * 2)", 7),
        ("EMA(c, n * 2)", "EMA(c, n / 0)", 7),
        ("low < edge", "gain > 4", 9),
        ("low < edge", "cur.unknown > 4", 9),
        ("stop_long = 2", "stop_long = 101", 10),
    ] {
        let err =
            script::compile(&source.replace(before, after), &[], &parameters).expect_err(after);
        assert!(
            format!("{err:#}").contains(&format!("第 {line} 行")),
            "{after} {err:#}"
        );
    }
    Ok(())
}

#[test]
fn invalid_programs_are_rejected_before_execution() {
    let catalog = Catalog::default();
    for (old, new) in [
        ("qxs 1", "qxs 2"),
        ("long = impulse", "long = past.time"),
        ("state balance = -1 ->", "state balance ="),
        ("window = 8", "window = 50"),
        ("exposure = 5", "exposure = false"),
        ("use ema20", "use nonexistent"),
        ("let impulse", "let window"),
        ("SMA(close, window)", "C[-1]"),
        ("raw - raw[interval]", "positive(raw)"),
        ("impulse\nlong", "impulse\ninput int window = 1\nlong"),
        ("set risk.cooldown_secs", "set risk.bogus"),
        ("positive(momentum)", "positive(momentum,1)"),
        ("use ema20", "use macd_line\nuse macd_line\nuse ema20"),
        ("positive(momentum)", "exec(1)"),
        ("SMA(close, window)", "UNKNOWN(close)"),
        ("slow = SMA(close, window)", "slow = SMA(close, window"),
        (
            "set replay.capital_usdt",
            "set timing = tick\nset replay.capital_usdt",
        ),
    ] {
        let source = DEMO.replace(old, new);
        assert_ne!(source, DEMO);
        let e = script::compile(&source, &catalog.indicator_catalog, &Parameters::new())
            .expect_err(new);
        if new.contains("UNKNOWN") {
            assert!(format!("{e:#}").contains("第 14 行"), "{e:#}")
        }
    }
    for (key, v) in [
        ("window", json!(10.5)),
        ("unknown", json!(8)),
        ("enabled", json!(1)),
        ("exposure", json!(-1)),
    ] {
        assert!(
            script::compile(
                DEMO,
                &catalog.indicator_catalog,
                &Parameters::from([(key.into(), v)])
            )
            .is_err()
        );
    }
}

#[test]
fn data_source_changes_retain_script_inputs_and_functions() -> anyhow::Result<()> {
    let catalog = Catalog::default();
    let source = format!("{DEMO}# keep this comment\nuse oi_qty\nmarket = oi_qty > 0\n");
    let compile =
        |text: &str| script::compile(text, &catalog.indicator_catalog, &Parameters::new());
    let mut profile = compile(&source)?.editable(&source)?.profile;
    let sources = json!({"open_interest":{"mode":"custom","exchanges":["binance"]}});
    profile["data_sources"] = sources.clone();
    let code = catalog.script_for(&profile)?;
    assert!(code.contains("# keep this comment"));
    assert!(code.contains("fn positive(raw)"));
    let params = Parameters::from([("window".into(), json!(17))]);
    let edited = script::compile(&code, &catalog.indicator_catalog, &params)?;
    assert_eq!(edited.profile["data_sources"], sources);
    assert_eq!(edited.inputs[0].value, json!(17));
    assert!(
        edited.profile["rules"]["indicator_library"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "slow" && row["expression"].as_str().unwrap().contains("17"))
    );
    // If logic also changed, the original formula must not reappear.
    profile["rules"]["risk"]["size"] = json!("9");
    let regenerated = catalog.script_for(&profile)?;
    let rebuilt = compile(&regenerated)?;
    assert_eq!(rebuilt.profile["data_sources"], sources);
    assert_eq!(rebuilt.profile["rules"]["risk"]["size"], "9");
    assert!(!regenerated.contains("size = exposure"));
    Ok(())
}

#[test]
fn replace_and_remove_multiline_settings_without_losing_code() -> anyhow::Result<()> {
    let catalog = Catalog::default();
    let source = format!(
        r#"{DEMO}
module data_sources.price = {{
  "mode":"custom", // replace the entire declaration
  "exchanges":["binance"]
}}
# keep sizing function and user notes
module margin_mode = "isolated"
"#
    );
    let compile =
        |text: &str| script::compile(text, &catalog.indicator_catalog, &Parameters::new());
    let mut profile = compile(&source)?.editable(&source)?.profile;
    profile["data_sources"] = json!({"price":{"mode":"custom","exchanges":["gate"]}});
    profile["margin_mode"] = json!("crossed");
    let code = catalog.script_for(&profile)?;
    assert!(code.contains("# keep sizing function and user notes"));
    assert!(code.contains("input float exposure"));
    assert!(!code.contains("binance") && !code.contains("isolated"));
    let mut expected = profile.clone();
    expected["rules"].as_object_mut().unwrap().remove("qxs");
    assert_eq!(compile(&code)?.profile, expected);
    for key in ["data_sources", "margin_mode"] {
        profile.as_object_mut().unwrap().remove(key);
        expected.as_object_mut().unwrap().remove(key);
    }
    let removed = catalog.script_for(&profile)?;
    assert!(removed.contains("fn positive(raw)"));
    assert!(!removed.contains("module data_sources") && !removed.contains("module margin_mode"));
    assert_eq!(compile(&removed)?.profile, expected);
    Ok(())
}

#[test]
fn factory_profiles_round_trip_including_costs_and_stages() -> anyhow::Result<()> {
    let c = Catalog::default();
    for p in c.factor_profiles.iter().chain(&c.managed_profiles) {
        let source = c
            .script_for(p)
            .unwrap_or_else(|e| panic!("{} {e:#}", p["id"]));
        assert!(source.contains("use "), "{source}");
        let program = script::compile(&source, &c.indicator_catalog, &Parameters::new())?;
        assert_eq!(program.profile["id"], p["id"]);
    }
    Ok(())
}

#[test]
fn code_sizing_and_archived_execution_use_the_correct_plan() -> anyhow::Result<()> {
    let c = Catalog::default();
    let build = |code: &str| script::compile(code, &c.indicator_catalog, &Parameters::new());
    for (keyword, method) in [
        ("size_principal", "principal"),
        ("size_equity", "equity"),
        ("size_lots", "lot_formula"),
        ("size_notional", "notional_formula"),
    ] {
        let text = DEMO.replace(
            "size = exposure",
            &format!("{keyword} = IF(side > 0, exposure, 2)"),
        );
        let compiled = build(&text)?;
        assert_eq!(compiled.profile["rules"]["sizing"]["method"], method);
        let source = c.script_for(&compiled.profile)?;
        assert_eq!(
            build(&source)?.profile["rules"]["sizing"],
            compiled.profile["rules"]["sizing"]
        );
        assert!(build(&format!("{text}size = 2\n")).is_err());
    }
    let archived: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/calibrated.json"))?;
    let source = c.script_for(&archived)?;
    assert!(source.contains("\narchive\n"));
    let compiled = build(&source)?.editable(&source)?;
    assert!(compiled.native().is_err());
    assert_eq!(c.script_for(&compiled.profile)?, source);
    assert!(!compiled.profile["rules"].is_object());
    let doc = serde_json::to_vec(&compiled.document())?;
    quantxzemo::strategy::layers::Profile::from_document(&doc)?.validate()?;
    assert!(build(&format!("{source}long = 1\n")).is_err());
    assert!(build(&format!("{source}module projection.context = {{}}\n")).is_err());
    Ok(())
}
