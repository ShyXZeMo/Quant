//! Independent price and publication clocks, using only synthetic observations.
use anyhow::Result;
use quantxzemo::{
    backtest,
    config::Job,
    domain::{Bar, decode},
    market::OpenInterest,
    strategy::script,
};
const START: i64 = 1_704_067_200;
const DEMO: &str = r#"qxs 1
strategy OI-TEST "持仓量回放"
symbol DEMO_USDT
period 15m
set first = true
use oi_qty
let lagged = OI_AT(300)
let gains = ROC(lagged, 2)
let threshold = PRIOR_QUANTILE(gains, gains > 0, 6, 0.5)
let signal = THROTTLE(gains >= threshold, 10800, 1, 3600)
state increasing = 0 -> IF(gains > 0, SELF+1, 0)
long = signal > 0
exit_long = age > 1800
size = 30
"#;

#[test]
fn strategy_interest_setting_survives_qxs_edits_and_rejects_unknown_venues() -> Result<()> {
    let c = quantxzemo::workbench::catalog::Catalog::default();
    let defs = &c.indicator_catalog;
    let mut p = script::compile(DEMO, defs, &Default::default())?
        .editable(DEMO)?
        .profile;
    p["aggregate_exchanges"] = serde_json::json!(["gate", "binance"]);
    let source = script::render(&p, defs)?;
    assert!(source.contains("module aggregate_exchanges"));
    let roundtrip = script::compile(&source, defs, &Default::default())?;
    assert_eq!(
        roundtrip.profile["aggregate_exchanges"],
        p["aggregate_exchanges"]
    );
    assert!(
        script::compile(
            &source.replace("binance", "unknown"),
            defs,
            &Default::default()
        )
        .is_err()
    );
    Ok(())
}

fn job() -> Result<Job> {
    let mut job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let c = quantxzemo::workbench::catalog::Catalog::default();
    let plan = script::compile(DEMO, &c.indicator_catalog, &Default::default())?.native()?;
    job.strategy = plan.strategy;
    job.simulation = plan.simulation.unwrap();
    job.data.interval_secs = 300;
    job.data.bars = (1..=120)
        .map(|i| Bar {
            ts: START + i * 300,
            open: 99.,
            close: 100.,
            high: 101.,
            low: 99.,
            volume: 1000.,
            ..Bar::default()
        })
        .collect();
    job.data.open_interest = (1..=120)
        .map(|i| {
            let ts = START + i * 300;
            OpenInterest {
                ts,
                value: 100. + (i % 22) as f64,
                visible_at: Some(ts + 1),
            }
        })
        .collect();
    Ok(job)
}

#[test]
fn trace_only_reads_published_snapshots_and_matches_execution() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut job = job()?;
    let path = root.join("rows.csv");
    assert_eq!(backtest::trace(&job, root, &path, false)?, 40);
    assert!(backtest::trace(&job, root, &path, false).is_err());
    let mut rows = csv::Reader::from_path(path)?;
    let header = rows.headers()?.clone();
    let index = |id: &str| header.iter().position(|s| s == id).unwrap();
    let mut count = 0;
    for (i, r) in rows.records().enumerate() {
        let row = r?;
        assert_eq!(&row[index("cur.oi_qty")], "");
        assert_eq!(
            row[index("cur.lagged")].parse::<usize>()?,
            100 + (i * 3 + 2) % 22
        );
        if i < 8 {
            assert_eq!(&row[index("cur.threshold")], "");
        }
        if !row[index("signal")].is_empty() {
            assert_eq!(&row[index("signal")], "long");
            assert_eq!(&row[index("cur.signal")], "1");
            count += 1;
        }
    }
    assert!(count > 0);
    assert_eq!(
        backtest::trace(&job, root, &root.join("all.csv"), true)?,
        120
    );
    let read = job.data.open_interest.clone();
    job.data.open_interest.clear();
    assert!(job.compile().is_err());
    job.data.open_interest = read;
    job.data.open_interest[4].ts -= 300;
    assert!(job.compile().is_err());
    Ok(())
}

#[test]
fn checkpoint_includes_visible_interest_only_and_persists_state() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut full = job()?;
    let mut prefix = full.clone();
    prefix.data.bars.truncate(60);
    prefix.data.open_interest.truncate(59);
    let old = root.join("old");
    backtest::run(&prefix, root, &old, None, |_, _| Ok(()))?;
    // Observation 60 was timestamped at the boundary but published a second later.
    full.data.open_interest[59].value += 500.;
    let resumed = backtest::run(
        &full,
        root,
        &root.join("resumed"),
        Some(&old),
        |_, _| Ok(()),
    )?;
    let fresh = backtest::run(&full, root, &root.join("full"), None, |_, _| Ok(()))?;
    assert_eq!(resumed, fresh);
    // Identical observations must not authorize a checkpoint from a
    // different group. The selected markets are part of its input.
    let mut combined = full.clone();
    combined.data.aggregate_exchanges.insert("binance".parse()?);
    let changed = root.join("changed-group");
    assert!(backtest::run(&combined, root, &changed, Some(&old), |_, _| Ok(())).is_err());
    assert!(!changed.exists());
    full.data.open_interest[58].value += 500.;
    let bad = root.join("rewritten");
    assert!(backtest::run(&full, root, &bad, Some(&old), |_, _| Ok(())).is_err());
    assert!(!bad.exists());
    Ok(())
}
