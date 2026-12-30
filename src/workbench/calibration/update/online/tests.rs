use super::*;
use crate::learning::runner::Cursor;
use crate::workbench::calibration::{
    stream,
    tests::{profile, seed},
};
use std::path::PathBuf;

// A complete ledger is only the oracle. The observer has no access to it
// during the scan and must publish every entry and partial release exactly once.
fn compare(bundle: &Bundle, c: &Compiled, expected: &[stream::Decision]) -> Result<()> {
    let m = &c.profile.execution_modules.context;
    let p = c
        .recipe
        .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?;
    let market = bundle.read(c)?;
    let mut cur = Cursor::new(&p)?;
    let mut changes = Changes::seed(&cur, c.recipe.price.is_some(), Default::default());
    stream::scan(
        bundle,
        &p,
        &market.sources(),
        &mut cur,
        &mut changes,
        &mut |_| Ok(()),
    )?;
    let mut edges = changes.take().into_iter();
    for row in expected {
        let Edge::Admit(r) = edges.next().context("missing admission")? else {
            anyhow::bail!("wrong edge")
        };
        assert_eq!(
            serde_json::to_value(&r.entry)?,
            serde_json::to_value(&row.entry)?
        );
        assert_eq!(
            (r.stop, r.stop_at, r.units),
            (row.stop, row.stop_at, row.units)
        );
        for item in &row.releases {
            let Edge::Release { id, at, cumulative } = edges.next().context("missing release")?
            else {
                anyhow::bail!("wrong release")
            };
            assert_eq!(
                (id, at, cumulative),
                (row.entry.id, item.at, item.cumulative)
            );
        }
    }
    for event in edges {
        // The historical report ends just before its exclusive boundary.
        assert!(matches!(event,Edge::Release{at,..} if at>=bundle.index.until as f64));
    }
    assert!(!expected.is_empty());
    eprintln!("verified {} independent admissions", expected.len());
    Ok(())
}

#[test]
fn changes_match_full_ledger_and_are_not_republished_after_warmup() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    seed(tmp.path());
    let mut c = compile(&profile())?;
    let bundle = Bundle::open(tmp.path(), &c)?;
    let cache = tmp.path().join("cache");
    archive::build(
        &bundle,
        &mut c,
        &cache,
        &tmp.path().join("signals"),
        &Preparation::default(),
    )?;
    let dir = cache.join(archive::key(&c, &bundle)?);
    let expected: Vec<stream::Decision> = decode(&std::fs::read(dir.join("signals.json"))?)?;
    compare(&bundle, &c, &expected)?;
    let cur: Cursor = decode(&std::fs::read(dir.join("state.json"))?)?;
    let mut changes = Changes::seed(&cur, false, Default::default());
    if let Some(p) = cur.current {
        use crate::learning::runner::Sink;
        changes.changed(&p)?;
        assert!(changes.take().is_empty());
    }
    Ok(())
}

fn local_fixture() -> Result<(Source, String)> {
    let path = PathBuf::from(std::env::var("QX_AUDIT_DATA")?);
    let profile = std::fs::read(std::env::var("QX_AUDIT_PROFILE")?)?;
    let program = compile(&decode(&profile)?)?;
    let bundle = Bundle::open(&path, &program)?;
    let key = archive::key(&program, &bundle)?;
    let cache = path.join("cache/state");
    ensure!(
        cache.join(&key).join("state.json").is_file(),
        "prepare the audit fixture first"
    );
    Ok((
        Source {
            bundle,
            program,
            cache,
        },
        key,
    ))
}

#[test]
#[ignore = "operator-provided immutable audit fixture"]
fn compare_saved_admissions() -> Result<()> {
    let (s, key) = local_fixture()?;
    let expected: Vec<stream::Decision> =
        decode(&std::fs::read(s.cache.join(key).join("signals.json"))?)?;
    compare(&s.bundle, &s.program, &expected)
}

#[tokio::test]
#[ignore = "public prices only, requires a local audit fixture"]
async fn public_signal_clock() -> Result<()> {
    let (s, key) = local_fixture()?;
    let signals = s.cache.with_file_name("signals");
    let live = Live::load(s, &key, &signals)?;
    crate::workbench::layered::verify_public_stream(live, intervals(3)).await
}

fn intervals(default: i64) -> i64 {
    std::env::var("QX_PUBLIC_INTERVALS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(default)
        .clamp(1, 1800)
}

#[test]
fn live_admissions_can_overlap_across_sides_without_replaying_warm_positions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    seed(tmp.path());
    let draft = crate::workbench::calibration::tests::hedged();
    let c = compile(&draft)?;
    assert!(c.plan.strategy.hedge && c.profile.execution_modules.hedge);
    let bundle = Bundle::open(tmp.path(), &c)?;
    let m = &c.profile.execution_modules.context;
    let p = c
        .recipe
        .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?;
    let market = bundle.read(&c)?;
    let mut cur = Cursor::new(&p)?;
    let mut changes = Changes::seed(&cur, false, Default::default());
    stream::scan(
        &bundle,
        &p,
        &market.sources(),
        &mut cur,
        &mut changes,
        &mut |_| Ok(()),
    )?;
    let mut active = std::collections::BTreeMap::new();
    let mut both = false;
    for e in changes.take() {
        match e {
            Edge::Admit(r) => {
                assert!(active.values().all(|(s, _)| *s != r.entry.side));
                assert!(active.insert(r.entry.id, (r.entry.side, r.units)).is_none());
                both |= active.len() == 2;
            }
            Edge::Release { id, cumulative, .. } => {
                let (_, n) = *active.get(&id).context("release without admission")?;
                assert!(cumulative <= n);
                if cumulative == n {
                    active.remove(&id);
                }
            }
        }
    }
    assert!(both, "opposite triggers should have independent lifetimes");
    assert_eq!(active.len(), cur.references().count());
    let data = serde_json::to_vec(&cur)?;
    let restored: Cursor = decode(&data)?;
    let mut fresh = Changes::seed(&restored, false, Default::default());
    for p in restored.references() {
        crate::learning::runner::Sink::changed(&mut fresh, p)?;
    }
    assert!(fresh.take().is_empty());
    Ok(())
}

fn synthetic_live(root: &std::path::Path, step: i64) -> Result<Live> {
    crate::workbench::calibration::tests::seed_market(root, "gate", step);
    let path = root.join("market.json");
    let mut index: Value = decode(&std::fs::read(&path)?)?;
    index["refresh"] = json!({"trade_volume":0.01,"source_volume":1,"price_venue":"binance"});
    std::fs::write(&path, serde_json::to_vec(&index)?)?;
    let mut profile = crate::workbench::calibration::tests::hedged();
    if step == 300 {
        profile["rules"]["minutes"] = json!(15);
    }
    profile["projection"]["context"]["interval"] = json!(step);
    let program = compile(&profile)?;
    let bundle = Bundle::open(root, &program)?;
    let key = archive::key(&program, &bundle)?;
    Live::load(
        Source {
            bundle,
            program,
            cache: root.join("cache"),
        },
        &key,
        &root.join("signals"),
    )
}

#[test]
fn runtime_grid_and_auxiliary_market_are_scoped_to_one_account() -> Result<()> {
    use crate::workbench::replay::SignalSource;
    let tmp = tempfile::tempdir()?;
    for (venue, tick, lot) in [
        ("gate", 0.01, 0.01),
        ("bitget", 0.1, 0.001),
        ("okx", 0.01, 0.1),
        ("binance", 0.05, 0.01),
    ] {
        let mut session = synthetic_live(tmp.path(), 60)?;
        let native = session
            .program()
            .profile
            .execution_modules
            .context
            .instrument();
        let contract = Instrument {
            exchange: venue.into(),
            tick_size: tick,
            lot_size: lot,
            ..native.clone()
        };
        let cfg = session.bind_markets(&contract, &contract, SignalSource::Account)?;
        assert!(session.financing.feed.is_none());
        assert_eq!(session.financing.market.as_ref(), Some(&contract));
        assert!(cfg.hedge);
        assert_eq!(cfg.context.venue, venue);
        assert_eq!(
            session
                .market
                .refresh
                .as_ref()
                .unwrap()
                .price_venue
                .as_deref(),
            Some(venue)
        );
        assert_eq!(session.source.bundle.index.venue, "gate");
        assert_eq!(
            session
                .program()
                .profile
                .execution_modules
                .context
                .tick_size,
            tick
        );
        let mut split = synthetic_live(tmp.path(), 60)?;
        let live = split.bind_markets(&native, &contract, SignalSource::Strategy)?;
        assert_eq!(split.financing.market.as_ref(), Some(&native));
        assert!(split.financing.feed.is_none());
        assert_eq!(live.context.lot_size, contract.units());
        assert_eq!(split.market.venue, "gate");
        assert_eq!(
            split
                .market
                .refresh
                .as_ref()
                .unwrap()
                .price_venue
                .as_deref(),
            Some("binance")
        );
        assert_eq!(
            split.program().profile.execution_modules.context.lot_size,
            native.units()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "local simulation with unsigned live prices"]
async fn public_minute_clock_with_dual_positions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let live = synthetic_live(tmp.path(), 60)?;
    crate::workbench::layered::verify_public_stream(live, intervals(2)).await
}

#[tokio::test]
#[ignore = "unsigned live public prices, temporary paper ledger only"]
async fn public_priority_price_and_basket_volume_follow_the_account_clock() -> Result<()> {
    use crate::{exchange::venue::Venue, market::sources::DataSources};
    let tmp = tempfile::tempdir()?;
    let mut live = synthetic_live(tmp.path(), 60)?;
    live.retime(10)?;
    let volume = std::env::var("QX_PUBLIC_VOLUME").unwrap_or_else(|_| "bitget".into());
    let choices: DataSources = serde_json::from_value(json!({
        "price":{"mode":"priority","exchanges":["okx","gate"]},
        "volume":{"mode":"custom","exchanges":["gate",volume]}
    }))?;
    choices.validate()?;
    live.source.program.inputs = Some(choices.resolve(Venue::Gate, Venue::Gate));
    crate::workbench::layered::verify_public_stream(live, intervals(3)).await
}

#[tokio::test]
#[ignore = "local simulation with unsigned live prices"]
async fn public_five_minute_clock_with_dual_positions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let live = synthetic_live(tmp.path(), 300)?;
    crate::workbench::layered::verify_public_stream(live, intervals(1)).await
}

#[test]
fn signal_funding_is_causal_matches_verified_history_and_is_not_doubled() -> Result<()> {
    use super::financing::Financing;
    use crate::market::funding::{Feed, Outcome, Rate, Update, Waiting};
    let tmp = tempfile::tempdir()?;
    seed(tmp.path());
    let draft = crate::workbench::calibration::tests::hedged();
    let c = compile(&draft)?;
    let mut bundle = Bundle::open(tmp.path(), &c)?;
    let m = &c.profile.execution_modules.context;
    let p = c
        .recipe
        .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?;
    let market = bundle.read(&c)?;
    let mut original = None;
    for i in [3, 2, 1] {
        let mut cur = Cursor::new(&p)?;
        let mut changes = Changes::seed(&cur, false, Default::default());
        bundle.index.until = crate::workbench::calibration::tests::T + i * 3600;
        stream::scan(
            &bundle,
            &p,
            &market.sources(),
            &mut cur,
            &mut changes,
            &mut |_| Ok(()),
        )?;
        if cur.funding_snapshot(&p, cur.last).is_some() {
            original = Some(cur);
            break;
        }
    }
    let mut cur = original.context("no reference positions in fixture")?;
    let at = cur.last;
    let initial = cur.funding;
    let mut verified = cur.clone();
    verified.fund(&p, at as f64, initial + 0.125);
    let (feed, mut worker) = Feed::channel(&m.instrument());
    let mut a = Financing::default();
    a.feed = Some(feed);
    let mut primed = cur.clone();
    a.warm.insert(at, 0.00125);
    a.observe(&mut primed, &p, at, 100.);
    assert_eq!(
        serde_json::to_value(&primed)?,
        serde_json::to_value(&verified)?
    );
    assert!(worker.requests.try_recv().is_err());
    a.observe(&mut cur, &p, at, 100.);
    assert_eq!(worker.requests.try_recv()?.at, at);
    worker.updates.send(Update {
        at,
        seen: at + 5,
        outcome: Outcome::Pending(Waiting::Publication),
    })?;
    for _ in 0..2 {
        worker.updates.send(Update {
            at,
            seen: at + 61,
            outcome: Outcome::Published(Rate {
                posted: at,
                value: 0.00125,
                mark: None,
            }),
        })?;
    }
    a.apply(&mut cur, at + 60);
    assert_eq!(a.count(), 1);
    assert_eq!(cur.funding, initial);
    a.apply(&mut cur, at + 61);
    assert_eq!(a.count(), 0);
    assert_eq!(
        serde_json::to_value(&cur)?,
        serde_json::to_value(&verified)?
    );
    Ok(())
}
