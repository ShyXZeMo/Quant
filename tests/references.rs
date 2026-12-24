use anyhow::Result;
use quantxzemo::{
    backtest,
    config::Job,
    domain::{Bar, decode},
    engine::Engine,
    exchange::replay_step,
};

fn linked() -> Job {
    decode(include_bytes!("../examples/linked.json")).unwrap()
}

#[test]
fn independently_lagged_market_requires_a_complete_320_bar_prefix() -> Result<()> {
    let mut job = linked();
    let source = &mut job.strategy.references[0];
    source.min_bars = 320;
    let start = 1704067200;
    let bar = Bar {
        open: 100.,
        high: 104.,
        low: 98.,
        close: 103.,
        volume: 10.,
        ..Bar::default()
    };
    let v = job.data.references.get_mut("spot").unwrap();
    *v = (0..320)
        .map(|i| Bar {
            ts: start - (319 - i) * 60,
            ..bar
        })
        .collect();
    let last = v.last_mut().unwrap();
    last.visible_at = Some(start + 18);
    job.data.interval_secs = 10;
    job.strategy.timing = quantxzemo::strategy::Timing::Intrabar;
    job.data.bars = (1..=11)
        .map(|i| Bar {
            ts: start + i * 10,
            ..bar
        })
        .collect();
    let plan = job.compile()?;
    assert!(plan.warmup_secs >= 320 * 60 + 15);
    let mut engine = Engine::new(&job, &plan);
    let mut signals = vec![];
    for &b in &job.data.bars {
        let step = replay_step(&mut engine, &job, &plan, b)?;
        signals.push(step.signal.is_some());
    }
    assert!(!signals[0]);
    assert!(signals[1]);
    assert!(signals[9]);
    assert!(!signals[10]);
    job.data.references.get_mut("spot").unwrap().remove(150);
    assert!(job.compile().is_err());
    Ok(())
}

#[test]
fn four_independent_sources_follow_the_legacy_publication_clock() -> Result<()> {
    use quantxzemo::{
        market::Market,
        strategy::{Clock, Frames, Reference, State, Timing},
    };
    let mut job = linked();
    let start = 1_704_067_200i64;
    let base = Bar {
        open: 100.,
        low: 97.,
        close: 101.,
        high: 102.,
        volume: 10.,
        ..Bar::default()
    };
    job.strategy.timing = Timing::Intrabar;
    job.strategy.period_secs = 900;
    job.data.interval_secs = 10;
    job.strategy.references.clear();
    job.data.references.clear();
    for (name, span) in [
        ("spot", 300u32),
        ("fast", 60),
        ("future", 300),
        ("peer", 300),
    ] {
        let source = Reference {
            id: name.to_owned(),
            interval_secs: span,
            delay_secs: 15,
            min_bars: 320,
            max_age_secs: span + 15,
        };
        let bars = (-319..=2)
            .map(|i| Bar {
                ts: start + i * i64::from(span),
                close: 101. + i as f64 / 100.,
                ..base
            })
            .collect();
        job.strategy.references.push(source);
        job.data.references.insert(name.into(), bars);
    }
    job.data.bars = (1..=36)
        .map(|i| Bar {
            ts: start + i * 10,
            ..base
        })
        .collect();
    let plan = job.compile()?;
    let slot = plan.library.slot("body")?;
    let mut market = Market::new(&plan, 10);
    for &b in &job.data.bars {
        market.push(&plan, &job.data, b, &mut State::default());
        for (i, source) in job.strategy.references.iter().enumerate() {
            let span = i64::from(source.interval_secs);
            let seen = (b.ts - 15) / span * span;
            let value = market.value(Clock::Reference(i), slot);
            if seen < start || seen > start + span * 2 {
                assert_eq!(value, None);
            } else {
                let expected = 1. + ((seen - start) / span) as f64 / 100.;
                assert!((value.unwrap() - expected).abs() < 1e-10);
            }
        }
    }
    Ok(())
}

#[test]
fn continuation_checks_only_observable_external_history() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let job = linked();
    let mut prefix = job.clone();
    prefix.data.bars.truncate(4);
    let old = root.join("old");
    let run =
        |s: &Job, path: &str| backtest::run(s, root, &root.join(path), Some(&old), |_, _| Ok(()));
    backtest::run(&prefix, root, &old, None, |_, _| Ok(()))?;
    let mut changed = job.clone();
    changed.data.references.get_mut("spot").unwrap()[3].high += 2.;
    let resumed = run(&changed, "resumed")?;
    let full = backtest::run(&changed, root, &root.join("full"), None, |_, _| Ok(()))?;
    assert_eq!(resumed, full);
    changed.data.references.get_mut("spot").unwrap()[2].high += 2.;
    assert!(run(&changed, "bad").is_err());
    assert!(!root.join("bad").exists());
    Ok(())
}
