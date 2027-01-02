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

pub(crate) fn profile() -> Value {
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
    seed_market(path, "gate", 60)
}
pub(super) fn seed_market(path: &Path, venue: &str, step: i64) {
    fs::create_dir_all(path).unwrap();
    let count = (END - T) / step;
    let mut files = json!({});
    let mut put = |name: &str, b: Vec<u8>| {
        files[name] = json!(dataset::hash(&b));
        fs::write(path.join(name), b).unwrap();
    };
    let price = |i: i64| 100. + 0.2 * ((i * step) as f64 / 420.).sin();
    put(
        "bars.bin",
        bytes((0..=count).flat_map(|i| {
            let t = (T + i * step) as f64;
            [t, price(i), t - step as f64, price(i - 1), 101., 99., 3.]
        })),
    );
    put(
        "marks.bin",
        bytes((0..=count).flat_map(|i| [(T + i * step) as f64, price(i)])),
    );
    put("funding.bin", vec![]);
    put("coverage.bin", vec![1; count as usize]);
    put(
        "trades.bin",
        bytes((0..count).flat_map(|i| [((T + i * step + 1) * 1000000) as f64, price(i), 500.])),
    );
    put(
        "source_300.bin",
        bytes((-380..=36).flat_map(|i| {
            [
                (T + i * 300) as f64,
                price((i - 1) * 300 / step),
                101.,
                99.,
                price(i * 300 / step),
                15.,
            ]
        })),
    );
    fs::write(
        path.join("market.json"),
        serde_json::to_vec(&json!({
            "version":1,"venue":venue,"symbol":"ETH_USDT","interval":step,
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
fn derived_signals_use_independent_prices_and_oi_but_settle_on_the_account_tape()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    seed_market(root, "gate", 10);
    let original = fs::read(root.join("bars.bin"))?;
    let mut index: Value = serde_json::from_slice(&fs::read(root.join("market.json"))?)?;
    let fast =
        bytes((1..=(END - T) / 10).flat_map(|i| [(T + i * 10) as f64, 115., 115., 115., 115., 9.]));
    let interest =
        bytes((-380..=36).flat_map(|i| [(T + i * 300) as f64, 1000., (T + i * 300) as f64]));
    for (name, data) in [("signal_bars.bin", fast), ("interest_300.bin", interest)] {
        index["files"][name] = json!(dataset::hash(&data));
        fs::write(root.join(name), data)?;
    }
    fs::write(root.join("market.json"), serde_json::to_vec(&index)?)?;
    let mut draft = profile();
    draft["projection"]["context"]["interval"] = json!(10);
    draft["rules"]["timing"] = json!("intrabar");
    draft["rules"]["indicator_library"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"oi_qty","name":"持仓量","expression":"OI_AT(0)","pane":"separate"}));
    draft["rules"]["groups"]["long"]["rows"][0]["formula"] =
        json!("cur.px > 110 && prev.oi_qty > 900");
    let report = root.join("result");
    let result = offline(&draft, root, &report, None, None)?;
    verify(&report)?;
    assert!(result.signals > 0 && result.fills > 1);
    let mut total = 0;
    for line in fs::read_to_string(report.join("execution.jsonl"))?.lines() {
        let row: Value = serde_json::from_str(line)?;
        for leg in row["trade"]["legs"].as_array().unwrap() {
            let units = leg["change"].as_i64().unwrap().unsigned_abs() as f64 * 0.01;
            let price = leg["value"].as_f64().unwrap() / units;
            assert!(
                (98.0..102.0).contains(&price),
                "execution leaked signal price {price} {leg}"
            );
            total += 1;
        }
    }
    assert_eq!(total, result.fills);
    assert_eq!(fs::read(root.join("bars.bin"))?, original);
    let c = compile(&draft)?;
    let snapshot = Bundle::open(root, &c)?;
    fs::write(root.join("signal_bars.bin"), [0; 48])?;
    assert!(snapshot.read(&c).is_err());
    Ok(())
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

pub(super) fn hedged() -> Value {
    let mut draft = profile();
    draft["rules"]["hedge"] = json!(true);
    draft["rules"]["groups"]["long"]["rows"][0]["formula"] = json!("cur.px >= 100");
    draft["rules"]["groups"]["short"]["rows"][0]["formula"] = json!("cur.px < 100");
    draft["projection"]["reference"]["quote"][0]["when"] = json!("age >= 2700");
    draft
}
#[test]
fn hedged_archive_matches_chronological_fills_and_has_one_capital_base() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    seed(path);
    let draft = hedged();
    let out = path.join("report");
    let s = offline(&draft, path, &out, None, None)?;
    verify(&out)?;
    assert!(s.closed_trades >= 2 && s.fills >= 4);
    assert!((s.cash - (s.capital + s.realized - s.fees - s.funding)).abs() < 1e-7);
    assert_eq!(s.orders, s.fills + s.cancelled + s.pending.len() as u64);
    let mut last = 0.;
    let mut positions = [0i64; 2];
    let mut both = false;
    let mut count = 0u64;
    let mut net = 0.;
    for line in fs::read_to_string(out.join("execution.jsonl"))?.lines() {
        let row: Value = serde_json::from_str(line)?;
        let t = &row["trade"];
        let side = usize::from(t["side"] == -1);
        for l in t["legs"].as_array().unwrap() {
            let at = l["at"].as_f64().unwrap();
            assert!(at >= last && at >= l["requested"].as_f64().unwrap());
            last = at;
            positions[side] += l["change"].as_i64().unwrap();
            assert!(positions[side] >= 0);
            both |= positions.iter().all(|v| *v > 0);
            count += 1;
        }
        if positions[side] == 0 {
            net += row["net"].as_f64().unwrap();
        }
    }
    assert_eq!([s.long_lots, s.short_lots], positions);
    assert_eq!(count, s.fills);
    assert!(both, "overlapping positions must appear in the report");
    if positions == [0, 0] {
        assert!((s.cash - s.capital - net).abs() < 1e-7);
    }
    Ok(())
}

#[test]
fn all_venues_and_observation_periods_can_replay_the_same_modules() -> anyhow::Result<()> {
    for venue in ["gate", "bitget", "okx", "binance"] {
        for step in [10, 60, 300] {
            let temp = tempfile::tempdir()?;
            let path = temp.path();
            seed_market(path, venue, step);
            for hedge in [false, true] {
                let mut draft = hedged();
                draft["rules"]["hedge"] = json!(hedge);
                draft["rules"]["minutes"] = json!(15);
                draft["projection"]["context"]["venue"] = json!(venue);
                draft["projection"]["context"]["interval"] = json!(step);
                let out = path.join(if hedge { "dual" } else { "single" });
                let report = offline(&draft, path, &out, None, None)?;
                verify(&out)?;
                assert!(report.fills > 0, "{venue} {step} dual={hedge}");
                assert_eq!(
                    report.capital,
                    draft["projection"]["costs"]["simulation"]["capital"]
                        .as_f64()
                        .unwrap()
                );
                assert!(
                    (report.cash - report.capital - report.realized + report.fees + report.funding)
                        .abs()
                        < 1e-7
                );
            }
        }
    }
    Ok(())
}

#[test]
fn independent_clocks_share_calibration_but_not_future_prices() -> anyhow::Result<()> {
    use crate::{
        backtest::calibrated,
        market::policy::{Evaluation as E, Matching as M, Runtime},
    };
    let share = tempfile::tempdir()?;
    let root = share.path();
    seed(root);
    let mut manifest: Value = serde_json::from_slice(&fs::read(root.join("market.json"))?)?;
    let count = (END - T) / 60;
    manifest["replacements"] = json!([{"exchange":"okx","symbol":"ETH_USDT",
        "from":T-300,"to":T,"step":300,"rows":1}]);
    let mask = (0..count)
        .map(|i| u8::from(i % 11 != 0))
        .collect::<Vec<_>>();
    let rows = bytes((0..count).filter(|i| i % 11 != 0).flat_map(|i| {
        [
            20_000, 25_000, 41_000, 230_000, 20_000_000, 45_000_000, 59_999_000,
        ]
        .into_iter()
        .filter(move |us| i < count - 1 || *us < 21_000_000)
        .flat_map(move |us| {
            [
                ((T + i * 60) * 1_000_000 + us) as f64,
                100. + (us % 7) as f64 / 100.,
                500.,
            ]
        })
    }));
    for (name, values) in [("coverage.bin", mask), ("trades.bin", rows)] {
        manifest["files"][name] = json!(dataset::hash(&values));
        fs::write(root.join(name), &values)?;
    }
    fs::write(root.join("market.json"), serde_json::to_vec(&manifest)?)?;
    let mut original = profile();
    original["rules"]["timing"] = json!("intrabar");
    let cache = root.join("state");
    let bundles = root.join("signals");
    let mut keys = std::collections::HashSet::new();
    for (step, evaluation) in [
        (60, E::Trade),
        (60, E::Ms20),
        (60, E::Ms200),
        (10, E::Trade),
        (300, E::Ms20),
        (10, E::Close),
    ] {
        let mut c = compile(&original)?;
        let progress = Preparation::default();
        let data = super::resample::prepare(
            Bundle::open(root, &c)?,
            &mut c,
            root,
            step,
            evaluation,
            &progress,
        )?;
        if step == 10 {
            let mask = super::resample::coverage(&data)?;
            assert_eq!(
                &mask[mask.len() - 6..],
                [1; 6],
                "empty tail must not turn into an estimate"
            );
        }
        assert!(keys.insert(archive::key(&c, &data)?));
        let stamp = archive::build(&data, &mut c, &cache, &bundles, &progress)?;
        assert!(stamp.progress.signals > 0);
        for matching in [M::Trades, M::Bars] {
            let runtime = Runtime {
                evaluation,
                matching,
            };
            let job = calibrated::timed_snapshot(
                &c.profile,
                T,
                END,
                Some(runtime),
                &data.index.replacements,
            )?;
            assert_eq!(job.data.replacements.len(), 1);
            let report = root.join(format!("result-{step}-{evaluation:?}-{matching:?}"));
            if evaluation == E::Trade && step == 60 && matching == M::Bars {
                let mut modified = job.clone();
                modified.data.replacements.clear();
                let result = calibrated::run(
                    &modified,
                    &bundles.join(&stamp.source.archive),
                    &report,
                    |_, _| Ok(()),
                );
                assert!(
                    result
                        .err()
                        .is_some_and(|e| e.to_string().contains("补源记录"))
                );
                assert!(!report.exists());
            }
            let watch = calibrated::run(
                &job,
                &bundles.join(&stamp.source.archive),
                &report,
                |_, _| Ok(()),
            )?;
            verify(&report)?;
            assert!(watch.signals > 0, "no signals {step} {runtime:?}");
            if step == 300 && matching == M::Bars {
                // This fixture explicitly releases after 180 seconds. With a
                // 300s K-line matcher every entry expires before the next open.
                assert_eq!(watch.fills, 0, "retroactive fill on the signal candle");
            } else {
                assert!(watch.fills > 0, "missing receipt {step} {runtime:?}");
            }
        }
    }
    assert_eq!(Bundle::open(root, &compile(&original)?)?.index.interval, 60);
    Ok(())
}

#[test]
#[ignore = "operator-supplied private offline verification data"]
fn private_ordered_replay() -> anyhow::Result<()> {
    use crate::{backtest::calibrated, market::policy::Runtime};
    let config: Value = serde_json::from_slice(&fs::read(std::env::var("QX_AUDIT_PROFILE")?)?)?;
    let mut c = compile(&config)?;
    let root = std::path::PathBuf::from(std::env::var("QX_AUDIT_DATA")?);
    let output = std::path::PathBuf::from(std::env::var("QX_AUDIT_DESTINATION")?);
    let step = std::env::var("QX_PUBLIC_STEP")?.parse()?;
    let runtime: Runtime = serde_json::from_value(
        json!({"evaluation":std::env::var("QX_PUBLIC_EVALUATION")?,"matching":std::env::var("QX_PUBLIC_MATCHING")?}),
    )?;
    fs::create_dir_all(&output)?;
    let data = super::resample::prepare(
        Bundle::open(&root, &c)?,
        &mut c,
        &output,
        step,
        runtime.evaluation,
        &Preparation::default(),
    )?;
    let signals = output.join("signals");
    let stamp = archive::build(
        &data,
        &mut c,
        &output.join("state"),
        &signals,
        &Preparation::default(),
    )?;
    eprintln!(
        "public history windows {}, evaluated admissions {}",
        stamp.progress.samples, stamp.progress.accepted
    );
    let from = stamp.source.until - 86400 * 30;
    let job = calibrated::timed_snapshot(&c.profile, from, stamp.source.until, Some(runtime), &[])?;
    let report = output.join(format!(
        "report-{step}-{:?}-{:?}",
        runtime.evaluation, runtime.matching
    ));
    let report = report.join(uuid::Uuid::new_v4().to_string());
    let finished = calibrated::run(
        &job,
        &signals.join(&stamp.source.archive),
        &report,
        |_, _| Ok(()),
    )?;
    verify(&report)?;
    assert!(finished.signals > 0 && finished.fills > 0);
    eprintln!(
        "verified {} signals and {} receipts",
        finished.signals, finished.fills
    );
    Ok(())
}

#[tokio::test]
#[ignore = "unsigned public market data, no account"]
async fn external_candle_replay() -> anyhow::Result<()> {
    use crate::{
        backtest::calibrated,
        market::policy::{Evaluation, Matching, Runtime},
    };
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    seed(root);
    let venue = std::env::var("QX_PUBLIC_VENUE").unwrap_or_else(|_| "gate".into());
    let now = chrono::Utc::now().timestamp();
    let until = (now - 3600) / 300 * 300;
    let hours = std::env::var("QX_PUBLIC_HOURS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(8);
    let request = std::env::var("QX_PUBLIC_STEP")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(5);
    let config = if let Ok(file) = std::env::var("QX_AUDIT_PROFILE") {
        serde_json::from_slice(&fs::read(file)?)?
    } else {
        profile()
    };
    let src = std::env::var_os("QX_AUDIT_DATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.to_owned());
    let mut run: super::Research = serde_json::from_value(json!({
        "profile":config,"symbol":"ETH_USDT","exchange":venue,"from":until-3600*hours,"until":until,
        "sample_seconds":request,"signal_source":venue,"research_settings":{},"source":"",
        "runtime":{"evaluation":"20ms","matching":"trades"},"rolling_snapshot":false,"start":"","end":""
    }))?;
    let mut c = compile(&config)?;
    let original = Bundle::open(&src, &c)?;
    super::historical::resolve(&original, &c, &mut run, false, now)?;
    let playback = run.playback.unwrap();
    assert!(playback.estimated && playback.covered_windows == 0);
    assert_eq!(playback.requested_seconds, request);
    let p = Preparation::default();
    let store = crate::storage::Store::open(&root.join("workspace")).await?;
    let cache = crate::workbench::history::cache::Cache::workspace(&store, "test").await?;
    let data = super::historical::download(&run, root, original, &mut c, &p, &cache).await?;
    assert_eq!(data.index.venue, venue);
    assert_eq!(data.index.interval, run.sample_seconds);
    let signals = root.join("signals");
    let stamp = archive::build(&data, &mut c, &root.join("state"), &signals, &p)?;
    let job = calibrated::timed_snapshot(
        &c.profile,
        run.from,
        run.until,
        Some(Runtime {
            evaluation: Evaluation::Close,
            matching: Matching::Bars,
        }),
        &data.index.replacements,
    )?;
    let report = root.join("report");
    let result = calibrated::run(
        &job,
        &signals.join(&stamp.source.archive),
        &report,
        |_, _| Ok(()),
    )?;
    verify(&report)?;
    let detail = crate::workbench::report::detail(&report, &run)?;
    assert_eq!(detail["replacements"], json!(job.data.replacements));
    eprintln!("provenance {:?}", job.data.replacements);
    eprintln!(
        "verified {venue} historical {}s, signals {} receipts {}",
        run.sample_seconds, result.signals, result.fills
    );
    let mut second = compile(&config)?;
    let previous = super::historical::download(
        &run,
        root,
        Bundle::open(&src, &second)?,
        &mut second,
        &p,
        &cache,
    )
    .await?;
    assert_eq!(previous.hash, data.hash);
    assert_eq!(previous.path, data.path);
    assert_eq!(
        compile(&config)?.profile.execution_modules.context.venue,
        "gate"
    );
    Ok(())
}

#[tokio::test]
async fn ordinary_tape_clocks_never_fill_the_triggering_print() -> anyhow::Result<()> {
    use crate::{
        backtest,
        storage::Store,
        workbench::{replay::Request, report},
    };
    let base = tempfile::tempdir()?;
    let db = Store::open(base.path()).await?;
    let dir = super::home::root(&db, "lab")?;
    let root = dir.join("datasets").join("Verified");
    seed(&root);
    let source = profile();
    let mut graph = source.clone();
    graph.as_object_mut().unwrap().remove("projection");
    graph["rules"]["timing"] = json!("intrabar");
    graph.as_object_mut().unwrap().remove("components");
    fs::write(
        dir.join("library.json"),
        br#"{"profiles":[],"datasets":["Verified"]}"#,
    )?;
    fs::write(
        root.join("instrument.json"),
        serde_json::to_vec(
            &compile(&source)?
                .profile
                .execution_modules
                .context
                .instrument(),
        )?,
    )?;
    let mut manifest: Value = serde_json::from_slice(&fs::read(root.join("market.json"))?)?;
    let mask = (0..180).map(|i| u8::from(i % 17 != 16)).collect::<Vec<_>>();
    let prints = bytes((0..180).filter(|i| i % 17 != 16).flat_map(|i| {
        [1, 4, 12, 18, 20, 21, 25, 36, 42, 54]
            .into_iter()
            .flat_map(move |s| {
                [
                    ((T + i * 60 + s) * 1_000_000) as f64,
                    100. + s as f64 * 0.01,
                    500.,
                ]
            })
    }));
    for (name, data) in [("coverage.bin", mask), ("trades.bin", prints)] {
        fs::write(root.join(name), &data)?;
        manifest["files"][name] = json!(dataset::hash(&data));
    }
    fs::write(root.join("market.json"), serde_json::to_vec(&manifest)?)?;
    let mut keys = std::collections::HashSet::new();
    for (width, mode, matcher) in [
        (60, "trade", "trades"),
        (60, "20ms", "trades"),
        (60, "200ms", "bars"),
        (60, "close", "trades"),
        (10, "trade", "trades"),
        (5, "200ms", "trades"),
        (300, "trade", "bars"),
    ] {
        let request: Request = serde_json::from_value(json!({
            "trade_archive":"Verified","symbol":"ETH_USDT","all_history":true,"sample_seconds":width,
            "runtime":{"evaluation":mode,"matching":matcher},"research_settings":{"initial_usdt":1000}
        }))?;
        let run = super::tape::resolve(&db, "lab", graph.clone(), request, END)?;
        assert!(keys.insert(run.key()?));
        let p = run.playback.unwrap();
        assert!(p.estimated && p.covered_windows > 0 && p.covered_windows < p.total_windows);
        let job = super::tape::prepare(&db, "lab", &run, &Preparation::default(), None)?;
        let dest = dir.join(format!("report-{width}-{mode}-{matcher}"));
        let result = backtest::run(
            &job,
            &crate::workbench::calibrated::root(&db, "lab"),
            &dest,
            None,
            |_, _| Ok(()),
        )?;
        verify(&dest)?;
        let details = report::detail(&dest, &run)?;
        assert_eq!(details["playback"], json!(p));
        assert!(
            result.signals > 0 && result.fills > 0,
            "{width} {mode} {matcher}"
        );
        let first = details["order_fills"][0]["ts"].as_i64().unwrap();
        if width == 60 {
            // The first print establishing the next candle occurs one
            // second after its grid boundary. Do not back-date that fill.
            let expected = if mode != "close" && matcher == "trades" {
                T + 4
            } else {
                T + 61
            };
            assert_eq!(first, expected, "{width} {mode} {matcher}");
        }
    }
    Ok(())
}

#[test]
fn qxs_projection_round_trip_and_stage_visibility() -> anyhow::Result<()> {
    use crate::{strategy::script, workbench::catalog::Catalog};
    let catalog = Catalog::default();
    let mut p = profile();
    p["projection"]["entry_rules"] = json!([{"tag":"weak","when":"volatility < 1","set":{}}]);
    p["projection"]["pullback_rules"] =
        json!([{"tag":"reduce_add","when":"AND(weak,adverse_bps>5)","set":{"add_scale":0.1}}]);
    let mut code = catalog.script_for(&p)?;
    assert!(code.contains("on entry \"weak\""));
    assert!(code.contains("on pullback \"reduce_add\""));
    code.push_str(r#"
input int riskLimit = 15 range 1 50
input float cut = 0.5 range 0.1 1
fn safe(x) = MIN(1, MAX(0, x))
bind projection.allocation.risk_pct = riskLimit
module projection.allocation.principal = {"base_usdt":100,"rounding":"exact","scale_budget":true,"scale_targets":true,"notional":"fixed"}
on entry conservative when AND(weak, volatility < cut) => pilot_lots = 2, plan_share = cut
on sizing "按波动 when 收缩" when warning => fraction = safe(cut)
"#);
    let compile_code = |s: &str| {
        script::compile(
            s,
            &catalog.indicator_catalog,
            &script::Parameters::from([("riskLimit".into(), json!(20))]),
        )
    };
    let compiled = compile_code(&code)?.editable(&code)?;
    assert_eq!(compiled.profile["projection"]["allocation"]["risk_pct"], 20);
    assert_eq!(
        compiled.profile["projection"]["entry_rules"][1]["set"]["plan_share"],
        0.5
    );
    assert!(
        !compiled.profile["components"]["sizing"][0]["set"]["fraction"]
            .as_str()
            .unwrap()
            .contains("safe")
    );
    assert_eq!(
        super::compile(&compiled.profile)?
            .profile
            .execution_modules
            .sizing()?
            .factor,
        10.
    );
    assert!(
        catalog
            .script_for(&compiled.profile)?
            .contains("riskLimit = 20")
    );
    for bad in [
        code.replace("volatility < cut", "adverse_bps < cut"),
        code.replace("plan_share = cut", "pilot_lots = cut"),
        code.replace("plan_share = cut", "unknown_action = cut"),
        code.replace("risk_pct = riskLimit", "wrong_field = riskLimit"),
        code.replace("risk_pct = riskLimit", "risk_pct = true"),
        format!("{code}module projection.entry_rules = []\n"),
        format!("{code}bind projection.allocation.risk_pct = 1\n"),
        format!("{code}on pullback blocked when weak => pilot_lots = 3\n"),
    ] {
        assert!(compile_code(&bad).is_err(), "unexpected success {bad}");
    }
    Ok(())
}
