//! Verify the complete multi-timeframe preset against an offline volume fixture.
use quantxzemo::{
    config::{JOB_FORMAT, Job},
    engine::{Action, Engine},
    exchange::replay_step,
    market::Dataset,
    workbench::{
        catalog::Catalog,
        replay::{Research, parse},
        tape::{Source, sample},
    },
};

#[tokio::test]
async fn volume_gated_entries_on_completed_bars() -> anyhow::Result<()> {
    let catalog = Catalog::default();
    let start = "2026-10-01";
    let end = "2026-11-01";
    let research = Research {
        market_sources: None,
        data_sources: None,
        aggregate_exchanges: Default::default(),
        profile: catalog.find("D2-1").unwrap().clone(),
        revision: Some(catalog.revision),
        symbol: "ETH_USDT".into(),
        exchange: "gate".into(),
        source: "sample".into(),
        start: start.into(),
        end: end.into(),
        from: parse(start)?,
        until: parse(end)?,
        research_settings: Default::default(),
        sample_seconds: 60,
        rolling_snapshot: false,
        signal_version: None,
        signal_source: Default::default(),
        playback: None,
        runtime: None,
        evaluation_ms: None,
    };
    let (plan, simulation) = research.compile()?;
    let instrument = Source::Sample
        .instrument(&research.exchange, &research.symbol)
        .await?;
    let from = research.from - (plan.warmup_secs as i64 + i64::from(plan.strategy.period_secs));
    let mut job = Job {
        format: JOB_FORMAT.into(),
        simulation,
        instrument,
        strategy: plan.strategy.clone(),
        basis: None,
        data: Dataset {
            signal_bars: Default::default(),
            data_sources: None,
            aggregate_exchanges: Default::default(),
            open_interest: vec![],
            ordered: None,
            replacements: vec![],
            cross: vec![],
            version: "multi-timeframe".into(),
            interval_secs: 60,
            trade_from: Some(research.from),
            bars: sample(&research.symbol, from, research.until, 60).collect(),
            events: vec![],
            references: Default::default(),
            archive: None,
            warmup_5m: vec![],
        },
    };
    // Use identical prices and timing. The unchanged sample lacks the volume
    // ratio for an initial entry, even though it has additional-only signals.
    let mut control = Engine::new(&job, &plan);
    for &bar in &job.data.bars {
        let step = replay_step(&mut control, &job, &plan, bar)?;
        assert!(step.fills.is_empty());
        if let Some(signal) = step.signal {
            let evidence = signal.evidence.unwrap();
            assert_eq!(evidence["qualification"]["setup"]["primary"], false);
            assert_eq!(evidence["reason"], "仅允许已有持仓加仓");
        }
    }
    assert!(control.signals > 0);
    for b in &mut job.data.bars {
        if ((b.ts - 1) / 300) % 4 == 0 {
            b.volume *= 6.;
        }
    }
    let plan = job.compile()?;
    let mut engine = Engine::new(&job, &plan);
    let mut delayed = None;
    let mut actions = vec![];
    let mut retests = 0;
    let mut breakouts = 0;
    for &b in &job.data.bars {
        let step = replay_step(&mut engine, &job, &plan, b)?;
        if let Some(signal) = step.signal {
            let e = signal.evidence.unwrap();
            let q = &e["qualification"];
            let t = q["at"].as_i64().unwrap();
            assert!(t <= b.ts && t % 300 == 0);
            let setup = &q["setup"];
            // Recompute the original five-minute ratio from minute volumes.
            // A delayed confirmation may already be in the next 5m window.
            let end = job.data.bars.partition_point(|bar| bar.ts <= t);
            let volume = |lo, hi| job.data.bars[lo..hi].iter().map(|b| b.volume).sum::<f64>();
            let ratio = 20. * volume(end - 5, end) / volume(end - 105, end - 5);
            assert!((setup["vol_ratio"].as_f64().unwrap() - ratio).abs() < 1e-10);
            if e["primary"] == true {
                assert_eq!(setup["primary"], true);
                assert!(setup["vol_ratio"].as_f64().unwrap() >= 1.3);
                assert_eq!(setup["firm"], 1.);
                assert_eq!(setup["aligned"], 1.);
                let c = &q["confirmation"];
                assert_eq!(c["at"], b.ts);
                for pair in [
                    ["depth_atr", "min_depth_atr"],
                    ["rebound_atr", "min_rebound_atr"],
                ] {
                    assert!(c[pair[0]].as_f64().unwrap() >= c[pair[1]].as_f64().unwrap());
                }
                if c["kind"] == "retest" {
                    assert!(b.ts > t && b.ts - t <= 900);
                    if b.ts - t >= 300 {
                        delayed = Some((t, b.ts, e.clone()));
                    }
                    retests += 1;
                } else {
                    assert_eq!(c["kind"], "breakout");
                    assert_eq!(b.ts, t);
                    breakouts += 1;
                }
            } else {
                assert_eq!(setup["additional"], true);
                assert!(q["confirmation"].is_null());
            }
        }
        for fill in step.fills {
            assert!(fill.signal_at >= research.from && fill.signal_at < b.ts);
            actions.push((fill.action, fill.side, fill.lots));
        }
    }
    assert_eq!((engine.signals, retests, breakouts), (105, 14, 11));
    // Restart between setup and confirmation, after the first candidate bar.
    let (t, confirmed_at, expected) = delayed.unwrap();
    let mut restored = Engine::new(&job, &plan);
    for &bar in job.data.bars.iter().take_while(|b| b.ts <= confirmed_at) {
        let step = replay_step(&mut restored, &job, &plan, bar)?;
        if bar.ts == t {
            restored = serde_json::from_slice(&serde_json::to_vec(&restored)?)?;
        }
        if bar.ts == confirmed_at {
            assert_eq!(step.signal.unwrap().evidence.unwrap(), expected);
        }
    }
    use Action::{Add, Close, Open, Reduce};
    use quantxzemo::domain::Side::{Long, Short};
    assert_eq!(actions.len(), 29);
    assert_eq!(
        &actions[..6],
        &[
            (Open, Short, 3),
            (Add, Short, 1),
            (Reduce, Short, 3),
            (Close, Short, 1),
            (Open, Long, 3),
            (Add, Long, 1)
        ]
    );
    Ok(())
}
