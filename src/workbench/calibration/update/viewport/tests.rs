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
    Source::local(root, &profile())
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
    source(d.path())?;
    let src = chart_source(d.path(), &profile(), "gate")?;
    let plan = Job::plan(&src, "gate", T - DAY, END + 555, END + 180)?;
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].lane, Lane::Tape);
    assert_eq!(
        (plan[1].lane, plan[1].start, plan[1].end),
        (Lane::Market, END, END + 120)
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
    assert_eq!(past[0].lane, Lane::Tape);
    assert!(past.len() >= 2);
    assert!(past[1..].iter().all(|j| j.lane == Lane::Market
        && j.end - j.start <= history_model::WEEK
        && j.start >= T + 358 * DAY));
    Ok(())
}

#[test]
fn a_cold_chart_becomes_available_without_running_a_strategy() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path();
    source(root)?;
    let signals = root.join("signals");
    let mut src = chart_source(root, &profile(), "gate")?;
    let q = Query {
        venue: "gate".into(),
        symbol: "ETH_USDT".into(),
        profile: profile(),
        start: T,
        end: END,
    };
    let read = |start, end| {
        read_chart(
            &Query {
                start,
                end,
                ..q.clone()
            },
            root,
            [start, end],
            END + 3600,
        )
    };
    let (cold, jobs) = read(T, END)?;
    assert_eq!(cold["chart"]["pending"], true);
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert_eq!(job.lane, Lane::Tape);
    let dir = job.folder(root);
    fs::create_dir_all(&dir)?;
    assert!(replay::calculate(&src, job, &dir)?);
    let (page, needed) = read(T, END)?;
    assert!(needed.is_empty() && !signals.exists());
    assert_eq!(page["chart_version"], 2);
    assert_eq!(page["chart"]["pending"], false);
    assert_eq!(page["coverage"], json!([[T, END]]));
    let rows = page["rows"].as_array().unwrap();
    assert!(rows.len() > 1);
    let middle = rows[1]["ts"].as_f64().unwrap().floor() as i64;
    let mut split = read(T, middle)?.0["rows"].as_array().unwrap().clone();
    split.extend_from_slice(read(middle, END)?.0["rows"].as_array().unwrap());
    assert_eq!(split, *rows);
    let now = read(END, END + 300)?.0;
    assert_eq!(now["latest_ts"], rows.last().unwrap()["ts"]);
    assert_eq!(now["rows"], json!([]));
    // Compare to a separate backtest; its decisions can disappear without
    // affecting a clean chart rebuild from observations.
    let base = archive::build(
        &src.bundle,
        &mut src.program,
        &src.cache,
        &signals,
        &crate::jobs::Preparation::default(),
    )?;
    let file = signals.join(&base.source.archive).join("signals.json");
    let original: Vec<crate::workbench::calibration::stream::Decision> = decode(&fs::read(&file)?)?;
    assert_eq!(rows.len(), original.len());
    for (tag, record) in rows.iter().zip(original) {
        assert_eq!(
            *tag,
            json!({"ts":record.stop_at,"pulse":record.entry.id,"side":record.entry.side,"price":record.entry.quote})
        );
    }
    fs::write(file, b"invalid old signals")?;
    let file = dir.join("computed.json");
    fs::remove_file(&file)?;
    assert!(read(T, END)?.0["rows"].as_array().unwrap().is_empty());
    assert!(replay::calculate(&src, job, &dir)?);
    assert_eq!(read(T, END)?.0, page);
    let mut changed: Value = decode(&fs::read(&file)?)?;
    changed["history"]["rows"][0]["price"] = json!(0.);
    fs::write(file, serde_json::to_vec(&changed)?)?;
    assert!(read(T, END).is_err());
    Ok(())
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

#[test]
fn independent_chart_never_inherits_verified_rows_or_a_different_priority_cursor() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path();
    let mut src = source(root)?;
    archive::build(
        &src.bundle,
        &mut src.program,
        &src.cache,
        &root.join("signals"),
        &crate::jobs::Preparation::default(),
    )?;
    let base = Query {
        venue: "gate".into(),
        symbol: "ETH_USDT".into(),
        profile: profile(),
        start: T,
        end: END,
    };
    let read = |q: &Query| read_chart(q, root, [T, END], END + 120);
    let local = chart_source(root, &base.profile, "gate")?;
    let job = read(&base)?.1.remove(0);
    let dir = job.folder(root);
    fs::create_dir_all(&dir)?;
    replay::calculate(&local, &job, &dir)?;
    let (confirmed, work) = read(&base)?;
    assert!(work.is_empty());
    assert!(!confirmed["rows"].as_array().unwrap().is_empty());
    let mut q = base.clone();
    q.profile["data_sources"] = json!({
        "price": {"mode":"priority","exchanges":["okx","gate"]},
        "volume": {"mode":"custom","exchanges":["gate","bitget"]}
    });
    let (preview, jobs) = read(&q)?;
    assert_eq!(preview["rows"], json!([]));
    assert_eq!(preview["coverage"], json!([]));
    assert_eq!(preview["chart"]["pending"], true);
    assert_ne!(preview["signal_version"], confirmed["signal_version"]);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].lane, Lane::Market);
    assert_eq!(jobs[0].key, preview["signal_version"]);
    let mut worker = chart_source(root, &q.profile, "gate")?;
    assert_eq!(Job::plan(&worker, "gate", T, END, END + 120)?, jobs);
    worker.bundle.index.interval = 10;
    assert_eq!(resolution(&worker, "gate"), 60);
    assert_eq!(worker.bundle.index.interval, 10);
    q.profile["data_sources"]["price"]["exchanges"] = json!(["gate", "okx"]);
    let alternate = read(&q)?.1.remove(0);
    assert_ne!(alternate.folder(root), jobs[0].folder(root));
    q.profile["backfill_exchanges"] = json!([]);
    assert_ne!(read(&q)?.1[0].key, alternate.key);
    assert_eq!(read(&base)?.0, confirmed);
    Ok(())
}
