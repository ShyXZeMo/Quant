use super::*;
use crate::{
    config::JOB_FORMAT,
    engine::{Action, Engine, Position, Reason},
    exchange::replay_step,
    market::Dataset,
    workbench::{
        catalog::Catalog,
        cross,
        replay::{Research, parse},
        tape::{Source, sample},
    },
};
use serde_json::Value;

async fn example(step: u32) -> Result<Job> {
    let catalog = Catalog::default();
    let (start, end) = ("2026-10-01", "2026-10-08");
    let run = Research {
        market_sources: None,
        data_sources: None,
        aggregate_exchanges: Default::default(),
        profile: catalog.find("ETH-A1").unwrap().clone(),
        revision: Some(catalog.revision),
        symbol: "ETH_USDT".into(),
        exchange: "gate".into(),
        source: "sample".into(),
        start: start.into(),
        end: end.into(),
        from: parse(start)?,
        until: parse(end)?,
        research_settings: Default::default(),
        sample_seconds: step,
        rolling_snapshot: false,
        signal_version: None,
        signal_source: Default::default(),
        playback: None,
        runtime: None,
        evaluation_ms: None,
    };
    let source = Source::Sample;
    let (plan, simulation) = run.compile()?;
    let instrument = source.instrument(&run.exchange, &run.symbol).await?;
    let first = run.first(&source, &plan)?;
    let cross = cross::collect(&source, &instrument, &plan.strategy, first, run.until).await?;
    Ok(Job {
        format: JOB_FORMAT.into(),
        simulation,
        instrument,
        strategy: plan.strategy,
        basis: None,
        data: Dataset {
            signal_bars: Default::default(),
            data_sources: None,
            aggregate_exchanges: Default::default(),
            open_interest: vec![],
            ordered: None,
            replacements: vec![],
            cross,
            version: "a1-sample".into(),
            interval_secs: step,
            trade_from: Some(run.from),
            bars: sample(&run.symbol, first, run.until, step).collect(),
            events: vec![],
            references: Default::default(),
            archive: None,
            warmup_5m: vec![],
        },
    })
}

// Computed independently with GateQuant staged.Inputs (indicator mode)
// on the identical ETH/BTC sample tape and paired spot closes, UTC.
#[tokio::test]
async fn staged_pulses_match_original_indicators_after_restart() -> Result<()> {
    compare(
        300,
        include_str!("../../../tests/fixtures/a1-indicators.json"),
        23,
    )
    .await
}

#[tokio::test]
async fn intrabar_pulses_match_original_indicators_after_restart() -> Result<()> {
    compare(
        10,
        include_str!("../../../tests/fixtures/a1-indicators-10s.json"),
        27,
    )
    .await
}

async fn compare(step: u32, fixture: &str, pulses: usize) -> Result<()> {
    let job = example(step).await?;
    let plan = job.compile()?;
    assert!(job.strategy.model.is_none());
    assert_eq!(job.strategy.period_secs, 900);
    assert_eq!(job.strategy.stages.pilot_pct, 20.);
    let mut expected: std::collections::BTreeMap<String, Value> = serde_json::from_str(fixture)?;
    assert_eq!(expected.len(), pulses);
    let mut engine = Engine::new(&job, &plan);
    let mut opened = 0;
    let mut waited = 0;
    for &bar in &job.data.bars {
        let step = replay_step(&mut engine, &job, &plan, bar)?;
        let opens = step.orders.iter().any(|o| o.action == Action::Open);
        opened += usize::from(opens);
        let Some(signal) = step.signal else { continue };
        let evidence = signal.evidence.unwrap();
        let actual = &evidence["staged"];
        if actual["waiting"].is_string() {
            assert!(!opens);
            waited += 1;
            engine = serde_json::from_slice(&serde_json::to_vec(&engine)?)?;
        }
        if actual["pulse_at"] != bar.ts {
            continue;
        }
        let prior = expected
            .remove(&bar.ts.to_string())
            .expect("unexpected signal");
        for (k, v) in prior.as_object().unwrap() {
            if let Some(n) = v.as_f64() {
                assert!(
                    (actual[k].as_f64().unwrap() - n).abs() < 1e-9,
                    "{} {k}",
                    bar.ts
                );
            } else {
                assert_eq!(&actual[k], v, "{} {k}", bar.ts);
            }
        }
    }
    assert!(expected.is_empty());
    assert!(opened > 0 && waited > 0);
    Ok(())
}

#[tokio::test]
async fn missing_or_invalid_reference_cannot_trade() -> Result<()> {
    let mut job = example(300).await?;
    let cfg = job.strategy.stages.adaptive.as_ref().unwrap();
    let bars = job.data.bars.iter().take(97);
    let mut clock = Clock::default();
    for &b in bars {
        assert_eq!(
            clock
                .decide(&job, b, Some(Side::Long), [true; 2], true)?
                .side,
            None
        );
    }
    assert_eq!(cfg.reference, "BTC_USDT");
    let mut data = std::mem::take(&mut job.data.cross);
    assert!(job.compile().is_err());
    data.iter_mut().find(|r| r.spot.is_some()).unwrap().spot = None;
    job.data.cross = data;
    assert!(job.compile().is_err());
    Ok(())
}

#[tokio::test]
async fn wide_candle_waits_then_confirms_direction_or_expires() -> Result<()> {
    let mut job = example(300).await?;
    let cfg = job.strategy.stages.adaptive.as_mut().unwrap();
    cfg.filter = DirectionFilter::Raw;
    cfg.pullback = false;
    cfg.scale = false;
    job.data.interval_secs = 10;
    let b = Bar {
        ts: 9010,
        open: 100.,
        high: 101.,
        low: 99.,
        close: 100.,
        ..Default::default()
    };
    let mut clock = Clock {
        closed: vec![b; 15].into(),
        ..Default::default()
    };
    let first = clock.decide(
        &job,
        Bar {
            high: 103.,
            low: 97.,
            ..b
        },
        Some(Side::Long),
        [true; 2],
        true,
    )?;
    assert!(first.alert && first.waiting.is_some() && first.intent.is_none());
    let mut expired = clock.clone();
    let second = clock.decide(
        &job,
        Bar {
            ts: 9020,
            close: 99.49,
            ..b
        },
        None,
        [true; 2],
        true,
    )?;
    assert!(second.confirmed);
    assert_eq!(second.side, Some(Side::Short));
    assert_eq!(second.intent.unwrap().goal, Some(0.15));
    let late = expired.decide(
        &job,
        Bar {
            ts: 9320,
            close: 99.49,
            ..b
        },
        None,
        [true; 2],
        true,
    )?;
    assert!(late.intent.is_none() && expired.waiting.is_none());
    Ok(())
}

#[tokio::test]
async fn rescue_cuts_are_cumulative_and_tail_trails() -> Result<()> {
    let job = example(300).await?;
    let cfg = job.strategy.stages.adaptive.as_ref().unwrap();
    let mut protection = Protection::default();
    protection.opened = 100;
    protection.reserve = true;
    protection.atr = 1.;
    let holding = Position {
        avg: 100.,
        lots: 100,
        stop: Some(98.),
        target: Some(104.),
        protection: Some(protection),
        ..Default::default()
    };
    let exit = |p: &mut Position, price| {
        Mark {
            side: Side::Long,
            now: 600,
            period: 900,
            price,
            trend: -1.,
            fee: 0.,
            can_reduce: true,
        }
        .exit(p, cfg)
    };
    let mut p = holding.clone();
    assert_eq!(exit(&mut p, 98.9), None);
    for (price, qty) in [(99.55, 25), (99.8, 25), (100.05, 30)] {
        assert_eq!(exit(&mut p, price), Some((Reason::Recovery, qty)));
        p.lots -= qty;
        assert_eq!(exit(&mut p, price), None);
        assert!(!p.protection.as_ref().unwrap().reserve);
    }
    assert_eq!(p.lots, 20);
    let mut p = holding;
    assert_eq!(exit(&mut p, 104.), Some((Reason::Tail, 75)));
    p.lots = 25;
    assert_eq!(exit(&mut p, 104.2), None);
    assert_eq!(exit(&mut p, 103.9), Some((Reason::Trail, 25)));
    Ok(())
}

#[tokio::test]
async fn independent_exit_distances_are_bounded_and_old_jobs_keep_their_ratio() -> Result<()> {
    let mut job = example(300).await?;
    let cfg = job.strategy.stages.adaptive.as_mut().unwrap();
    for (atr, stop, target) in [
        (0.05, 1.2, 0.32),
        (0.34, 3.91, 0.34),
        (0.7, 3.98, 0.7),
        (3., 3.98, 1.8),
    ] {
        let (s, t) = cfg.distances(atr, 100.).unwrap();
        assert!((s - stop).abs() < 1e-9 && (t - target).abs() < 1e-9);
    }
    cfg.stop_pct = Some(1.);
    assert_eq!(cfg.distances(0.7, 100.), Some((1., 0.7)));
    cfg.stop_pct = Some(3.98);
    cfg.take_pct = Some(0.48);
    cfg.fixed_take = true;
    cfg.fixed_stop = true;
    assert_eq!(cfg.distances(0.05, 100.), Some((3.98, 0.48)));
    cfg.atr_exits.as_mut().unwrap().stop = [4., 1.];
    assert!(job.compile().is_err());
    let cfg = job.strategy.stages.adaptive.as_mut().unwrap();
    cfg.atr_exits = None;
    cfg.atr_multiple = 2.;
    cfg.reward_risk = Some(1.5);
    cfg.fixed_take = false;
    cfg.fixed_stop = false;
    cfg.stop_pct = None;
    cfg.take_pct = None;
    let payload = serde_json::to_value(&*cfg)?;
    assert!(payload.get("atr_exits").is_none());
    let legacy: Adaptive = serde_json::from_value(payload)?;
    assert_eq!(legacy.distances(1., 100.), Some((2., 3.)));
    Ok(())
}

#[tokio::test]
async fn both_sides_anchor_at_pilot_fill_and_preserve_levels_on_add() -> Result<()> {
    use crate::engine::{Order, Receipt};
    let mut job = example(300).await?;
    job.instrument.tick_size = 0.01;
    for side in Side::BOTH {
        let mut p = Position::default();
        let mut order = Order {
            id: 1,
            signal_at: 1,
            visible_at: 1,
            action: Action::Open,
            side,
            reason: Reason::Signal,
            lots: 10,
            filled: 0,
            budget_lots: 50,
            stop_pct: Some(3.98),
            take_pct: Some(1.),
            part: None,
            intent: Some(Intent {
                atr: 1.,
                price: 101.,
                goal: None,
                reduced: false,
                reserve: true,
            }),
        };
        let mut receipt = Receipt {
            order_id: 1,
            at: 2,
            visible_at: 2,
            price: 100.,
            lots: 10,
            fee: 0.,
        };
        p.increase(&job, &order, &receipt);
        let (stop, take) = (p.stop.unwrap(), p.target.unwrap());
        assert!((stop - (100. - side.sign() * 3.98)).abs() < 1e-9);
        assert!((take - (100. + side.sign())).abs() < 1e-9);
        order.action = Action::Add;
        order.reason = Reason::Pullback;
        order.intent = None;
        receipt.price = 100. - side.sign();
        p.increase(&job, &order, &receipt);
        assert_ne!(p.avg, 100.);
        assert_eq!((p.stop, p.target), (Some(stop), Some(take)));
    }
    Ok(())
}

#[tokio::test]
async fn hedged_confirmation_can_enter_the_free_side_without_replacing_held_protection()
-> Result<()> {
    let mut job = example(300).await?;
    job.strategy.hedge = true;
    job.strategy.risk.exit_on_opposite = false;
    let cfg = job.strategy.stages.adaptive.as_mut().unwrap();
    cfg.filter = DirectionFilter::Raw;
    cfg.pullback = false;
    cfg.scale = false;
    job.data.cross.clear();
    job.compile()?;
    job.data.interval_secs = 10;
    let b = Bar {
        ts: 9010,
        open: 100.,
        high: 101.,
        low: 99.,
        close: 100.,
        ..Default::default()
    };
    for side in Side::BOTH {
        let mut free = [false; 2];
        free[side.index()] = true;
        let mut clock = Clock {
            closed: vec![b; 15].into(),
            ..Default::default()
        };
        let impulse = clock.decide(
            &job,
            Bar {
                high: 103.,
                low: 97.,
                ..b
            },
            Some(side),
            free,
            true,
        )?;
        assert!(impulse.waiting.is_some());
        let mut saved: Clock = serde_json::from_slice(&serde_json::to_vec(&clock)?)?;
        let next = saved.decide(
            &job,
            Bar {
                ts: 9020,
                close: 100. + side.sign() * 0.51,
                ..b
            },
            Some(side.other()),
            free,
            true,
        )?;
        assert!(next.confirmed && next.intent.is_some());
        assert_eq!(next.side, Some(side));
        let rejected = clock.decide(
            &job,
            Bar {
                ts: 9020,
                close: 100. - side.sign() * 0.51,
                ..b
            },
            None,
            free,
            true,
        )?;
        assert!(rejected.intent.is_none() && rejected.side.is_none());
    }
    Ok(())
}
