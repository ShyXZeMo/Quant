//! Independent synthetic prices and rules. No exported decisions or credentials.
use super::{
    archive, compile,
    dataset::{self, Bundle},
    offline,
};
use crate::{backtest::verify, jobs::Preparation};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(super) const T: i64 = 1_704_067_200;
pub(super) const END: i64 = T + 10800;

pub(super) fn profile() -> Value {
    let mut exec =
        serde_json::from_str::<Value>(include_str!("../../../tests/fixtures/calibrated.json"))
            .unwrap()["execution_modules"]
            .take();
    exec.as_object_mut().unwrap().remove("calibrated");
    exec["dataset"] = json!("Lab");
    exec["sample_closes"] = json!(true);
    exec["max_open_delay_secs"] = json!(60);
    exec["price_buffer_bps"] = json!(0.);
    exec["context"]["lot_size"] = json!(0.01);
    exec["entry_rules"] = json!([]);
    exec["pullback_rules"] = json!([]);
    exec["reference"] = json!({
        "notional":100,"accounting":exec["costs"]["simulation"],"leverage":3,
        "capacity":1,"stop_atr":2,"take_atr":3,"stop_band":[0.03,0.06],"take_band":[0.01,0.04],
        "cooldown":0,"loss_limit":0,"require_free":false,"memory":[],"target":[],"candle":[],
        "quote":[{"name":"timed","when":"age >= 180","set":{"close":"1"}}]
    });
    let mut p: Value = serde_json::from_str::<Value>(include_str!(
        "../../../config/workbench.json"
    ))
    .unwrap()["factor_profiles"][0]
        .take();
    p["id"] = json!("SYN-TEST");
    p["name"] = json!("合成信号测试");
    let r = &mut p["rules"];
    r["hedge"] = json!(false);
    r["leverage"] = json!(3);
    r["minutes"] = json!(5);
    r["warmup"] = json!(20);
    r["clean_warmup"] = json!(20);
    r["indicator_library"] = json!([{"id":"px","name":"收盘","expression":"close","pane":"price"}]);
    r["groups"] = json!({
        "market":{"mode":"all","threshold":1,"rows":[]},
        "long":{"mode":"all","threshold":1,"rows":[{"formula":"cur.px > 0","weight":1}]},
        "short":{"mode":"all","threshold":1,"rows":[{"formula":"cur.px < 0","weight":1}]}
    });
    r["risk"] = json!({"size":"0.5","stop_long":"3","stop_short":"3","trailing":false,
        "activation":"1","giveback":"50","wick":"0","tighten":[]});
    p["projection"] = exec;
    p["components"] = json!({});
    p
}
fn bytes(rows: impl IntoIterator<Item = f64>) -> Vec<u8> {
    rows.into_iter().flat_map(f64::to_le_bytes).collect()
}
pub(super) fn seed(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let mut files = json!({});
    let mut put = |name: &str, b: Vec<u8>| {
        files[name] = json!(dataset::hash(&b));
        fs::write(path.join(name), b).unwrap();
    };
    let price = |i: i64| 100. + 0.2 * (i as f64 / 7.).sin();
    put(
        "bars.bin",
        bytes((0..=180).flat_map(|i| {
            let t = (T + i * 60) as f64;
            [t, price(i), t - 60., price(i - 1), 101., 99., 3.]
        })),
    );
    put(
        "marks.bin",
        bytes((0..=180).flat_map(|i| [(T + i * 60) as f64, price(i)])),
    );
    put("funding.bin", vec![]);
    put("coverage.bin", vec![1; 180]);
    put(
        "trades.bin",
        bytes((0..180).flat_map(|i| [((T + i * 60 + 1) * 1000000) as f64, price(i), 500.])),
    );
    put(
        "source_300.bin",
        bytes((-380..=36).flat_map(|i| {
            [
                (T + i * 300) as f64,
                price((i - 1) * 5),
                101.,
                99.,
                price(i * 5),
                15.,
            ]
        })),
    );
    fs::write(
        path.join("market.json"),
        serde_json::to_vec(&json!({
            "version":1,"venue":"gate","symbol":"ETH_USDT","interval":60,
            "start":T,"until":END,"models":[],"files":files
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn generates_decisions_from_indicators_and_reuses_them_for_new_costs() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    seed(dir);
    let mut draft = profile();
    let out = dir.join("report");
    let r = offline(&draft, dir, &out, None, None).unwrap();
    verify(&out).unwrap();
    assert!(r.signals > 1 && r.closed_trades > 0);
    assert!(!dir.join("signals.json").exists());
    let c = compile(&draft).unwrap();
    let data = Bundle::open(dir, &c).unwrap();
    let key = archive::key(&c, &data).unwrap();
    // Constant positive conditions, three hours of five-minute bars.
    // The optional close must never count a second pulse in the same bar.
    let stamp: archive::Stamp = serde_json::from_slice(
        &fs::read(dir.join("cache/state").join(&key).join("status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(stamp.progress.signals, 36);
    let mut closed = draft.clone();
    closed["rules"]["timing"] = json!("close");
    let mut close_plan = compile(&closed).unwrap();
    let other = archive::build(
        &data,
        &mut close_plan,
        &dir.join("cache/state"),
        &dir.join("cache/signals"),
        &Preparation::default(),
    )
    .unwrap();
    assert_eq!(other.progress.signals, 36);
    assert_ne!(other.source.archive, stamp.source.archive);
    draft["id"] = json!("ANOTHER");
    draft["name"] = json!("另一策略");
    draft["projection"]["costs"]["simulation"]["fee_bps"] = json!(15);
    draft["projection"]["auto_update"] = json!(true);
    assert_eq!(key, archive::key(&compile(&draft).unwrap(), &data).unwrap());
    let other = offline(&draft, dir, &dir.join("other"), None, None).unwrap();
    assert_eq!(r.signals, other.signals);
    assert_ne!(r.fees, other.fees);
    draft["components"]["screen"] =
        json!({"rules":[{"name":"flip","when":"raw > 0","set":{"side":"-raw"}}]});
    assert_ne!(key, archive::key(&compile(&draft).unwrap(), &data).unwrap());
    let reversed = offline(&draft, dir, &dir.join("reversed"), None, None).unwrap();
    assert_ne!(r.tape_sha256, reversed.tape_sha256);
}

#[test]
fn workspace_allowlist_and_content_hash_are_both_required() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    let market = dir.join("datasets/Lab");
    seed(&market);
    let mut draft = profile();
    let mut c = compile(&draft).unwrap();
    let file = dir.join("library.json");
    fs::write(&file, r#"{"datasets":[],"profiles":[]}"#).unwrap();
    assert!(Bundle::workspace(dir, &c).is_err());
    fs::write(file, r#"{"datasets":["Lab"],"profiles":[]}"#).unwrap();
    let data = Bundle::workspace(dir, &c).unwrap();
    assert!(data.read(&c).is_ok());
    fs::write(market.join("source_300.bin"), [0; 48]).unwrap();
    assert!(
        archive::build(
            &data,
            &mut c,
            &dir.join("cache"),
            &dir.join("signals"),
            &Preparation::default()
        )
        .is_err()
    );
    draft["projection"]["dataset"] = json!("../Lab");
    assert!(compile(&draft).is_err());
}

#[test]
fn compiler_limits_actions_to_the_selected_stages() {
    let mut p = profile();
    let direction = json!({"fit":{"window":{"months":2,"minimum":8,"cadence":"latest"},"penalty":1},
        "warmup_months":0,"horizons_hours":[1],"max_delay_secs":30,"max_open_delay_secs":30,
        "discard_month_crossings":false});
    p["components"]["screen"] =
        json!({"rules":[{"name":"weak","when":"rank < 0.2","set":{"allow":"0"}}]});
    assert!(compile(&p).is_err());
    p["components"]["screen"]["direction"] = direction.clone();
    compile(&p).unwrap();
    p["components"]["sizing"] =
        json!([{"name":"down","when":"score < 0","set":{"fraction":"0.5"}}]);
    assert!(compile(&p).is_err());
    p["components"]["price"] = json!({"kind":"rolling","calibration":direction});
    compile(&p).unwrap();
    p["components"]["protection"] =
        json!([{"name":"trim","when":"failure > 0.8","set":{"reduce":"0.5"}}]);
    assert!(compile(&p).is_err());
    p["components"]["recovery"] = json!({"fit":direction["fit"],"threshold":0.1,"min_secs":30});
    compile(&p).unwrap();
    p["projection"]["training_rules"] = json!([]);
    compile(&p).unwrap();
    assert!(crate::workbench::profile::compile(&p, "ETH_USDT", &Default::default()).is_err());
    p.as_object_mut().unwrap().remove("projection");
    crate::workbench::profile::compile(&p, "ETH_USDT", &Default::default()).unwrap();
    p["components"]["screen"]["rules"][0]["when"] = json!("failure > 0.8");
    assert!(crate::workbench::profile::validate(&p).is_err());
}

#[tokio::test]
async fn local_predecessor_must_match_and_never_replaces_an_edit_or_a_deletion()
-> anyhow::Result<()> {
    use crate::{storage::Store, workbench::catalog::Catalog};
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    let custom = temp.path().join("private-sources");
    fs::write(
        db.root.join("strategy-home.json"),
        serde_json::to_vec(&json!({"root":custom}))?,
    )?;
    let dir = super::home::root(&db, "one")?;
    assert_ne!(dir, super::home::root(&db, "two")?);
    fs::create_dir_all(dir.join("previous"))?;
    fs::create_dir_all(dir.join("profiles"))?;
    let mut former: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/calibrated.json"))?;
    former["id"] = json!("SYN-TEST");
    fs::write(
        dir.join("previous/SYN-TEST.json"),
        serde_json::to_vec(&former)?,
    )?;
    fs::write(
        dir.join("profiles/SYN-TEST.json"),
        serde_json::to_vec(&profile())?,
    )?;
    let library = json!({"profiles":["SYN-TEST"],"replacements":["SYN-TEST"],"datasets":["Lab"]});
    fs::write(dir.join("library.json"), serde_json::to_vec(&library)?)?;
    let mut old = Catalog::default();
    old.put(former.clone(), true)?;
    let mut fresh = old.clone();
    super::home::attach(&db, "one", &mut fresh);
    assert_eq!(fresh.find("SYN-TEST"), Some(&profile()));
    assert!(!fresh.managed_profiles.iter().any(|p| p["id"] == "SYN-TEST"));
    assert_eq!(old.find("SYN-TEST"), Some(&former));
    fresh.remove("SYN-TEST")?;
    super::home::attach(&db, "one", &mut fresh);
    assert!(fresh.find("SYN-TEST").is_none());
    let mut removed = Catalog::default();
    super::home::attach(&db, "one", &mut removed);
    assert!(removed.find("SYN-TEST").is_none());
    let mut busy = old.clone();
    busy.active = former.clone();
    super::home::attach(&db, "one", &mut busy);
    assert_eq!(busy.find("SYN-TEST"), Some(&former));
    super::home::attach(&db, "two", &mut old);
    assert_eq!(old.find("SYN-TEST"), Some(&former));
    former["name"] = json!("保留我的编辑");
    old.put(former.clone(), false)?;
    super::home::attach(&db, "one", &mut old);
    assert_eq!(old.find("SYN-TEST"), Some(&former));
    Ok(())
}
