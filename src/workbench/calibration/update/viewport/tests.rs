use super::super::super::tests::{END, T, profile, seed};
use super::*;
use std::fs;

fn source(root: &Path) -> Result<Source> {
    let dir = root.join("datasets/Lab");
    seed(&dir);
    let path = dir.join("market.json");
    let mut index: Value = decode(&fs::read(&path)?)?;
    index["refresh"] = json!({"trade_volume":0.01,"source_volume":1.});
    fs::write(path, serde_json::to_vec(&index)?)?;
    fs::write(
        root.join("library.json"),
        br#"{"profiles":["SYN-TEST"],"datasets":["Lab"]}"#,
    )?;
    Source::local(root, &root.join("signals"), &profile())
}

#[test]
fn chart_step_tracks_the_market_without_changing_strategy_parameters() {
    assert_eq!(chart_step("gate", 10), 10);
    for venue in ["bitget", "okx", "binance"] {
        assert_eq!(chart_step(venue, 10), 60);
        assert_eq!(chart_step(venue, 60), 60);
        assert_eq!(chart_step(venue, 300), 300);
    }
}

#[test]
fn only_closed_steps_of_the_requested_market_can_advance() -> Result<()> {
    let d = tempfile::tempdir()?;
    let src = source(d.path())?;
    let plan = Job::plan(&src, "gate", T - DAY, END + 555, END + 180)?;
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].lane, Lane::Base);
    assert_eq!(
        (plan[1].lane, plan[1].start, plan[1].end),
        (Lane::Tail, END, END + 120)
    );
    assert!(plan.iter().all(|job| job.start >= T));
    let other = Job::plan(&src, "bitget", T - 300, END + 555, END + 181)?;
    assert!(
        other
            .iter()
            .all(|job| job.venue == "bitget" && job.lane == Lane::Market && job.start >= T)
    );
    assert_eq!(other[0].end, END + 180);
    assert_ne!(other[0].folder(d.path()), plan[1].folder(d.path()));
    let past = Job::plan(&src, "gate", T + 365 * DAY, T + 366 * DAY, T + 400 * DAY)?;
    assert_eq!(past[0].lane, Lane::Base);
    assert!(past.len() >= 2);
    assert!(
        past[1..]
            .iter()
            .all(|j| j.lane == Lane::Market && j.end - j.start <= WEEK && j.start >= T + 358 * DAY)
    );
    Ok(())
}

#[test]
fn a_cold_chart_becomes_available_without_running_a_strategy() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path();
    let mut src = source(root)?;
    let q = Query {
        venue: "gate".into(),
        symbol: "ETH_USDT".into(),
        profile: profile(),
        start: T,
        end: END,
    };
    let cold = read_chart(&q, root, &src.signals, [T, END], END + 120)?;
    assert_eq!(cold.0["chart"]["pending"], true);
    assert_eq!(cold.1.len(), 1);
    assert_eq!(cold.1[0].lane, Lane::Base);
    archive::build(
        &src.bundle,
        &mut src.program,
        &src.cache,
        &src.signals,
        &crate::jobs::Preparation::default(),
    )?;
    let (page, required) = read_chart(&q, root, &src.signals, [T, END], END + 120)?;
    assert!(required.is_empty());
    assert_eq!(page["chart"]["pending"], false);
    assert_eq!(page["coverage"], json!([[T, END]]));
    assert!(page["rows"].as_array().unwrap().len() > 1);
    assert_eq!(page["chart"]["rows"], json!([]));
    let archive = src.signals.join(page["archive"].as_str().unwrap());
    fs::rename(&archive, root.join("offline-copy"))?;
    let (restored, missing) = read_chart(&q, root, &src.signals, [T, END], END + 120)?;
    assert_eq!(restored["chart"]["pending"], true);
    assert_eq!(missing[0].lane, Lane::Base);
    archive::build(
        &src.bundle,
        &mut src.program,
        &src.cache,
        &src.signals,
        &crate::jobs::Preparation::default(),
    )?;
    let (ready, remaining) = read_chart(&q, root, &src.signals, [T, END], END + 120)?;
    assert_eq!(ready["rows"], page["rows"]);
    assert!(remaining.is_empty());
    assert!(!src.cache.join(&cold.1[0].key).join("latest.json").exists());
    Ok(())
}
#[test]
fn an_empty_verified_window_overrides_every_estimate() {
    assert_eq!(
        uncovered(5, 55, &[[0, 10], [15, 21], [20, 27], [27, 31], [51, 77]]),
        vec![[10, 15], [31, 51]]
    );
    assert_eq!(
        uncovered(25, 31, &[[12, 26], [26, 50]]),
        Vec::<[i64; 2]>::new()
    );
}

#[test]
fn browser_can_round_trip_whole_numbers_without_admitting_a_draft() {
    let saved = json!({"id":"A","values":[0.0, -3.0, {"scale":1.0, "cut":0.5}]});
    let shown = json!({"id":"A","values":[0, -3, {"scale":1, "cut":0.5}]});
    assert!(same_preview(&saved, &shown));
    assert!(same_preview(&shown, &saved));
    for draft in [
        json!({"id":"A","values":[0, -3, {"scale":1, "cut":0.5000000000000001}]}),
        json!({"id":"A","values":[0, -3, {"scale":"1", "cut":0.5}]}),
        json!({"id":"A","values":[0, -3, {"scale":1, "cut":0.5, "flag":null}]}),
        json!({"id":"A","values":[-3, 0, {"scale":1, "cut":0.5}]}),
        json!({"id":"A","values":[0, -3]}),
    ] {
        assert!(!same_preview(&saved, &draft));
    }
    assert!(!same_preview(
        &json!(9_007_199_254_740_993_u64),
        &json!(9_007_199_254_740_992.0)
    ));
}
