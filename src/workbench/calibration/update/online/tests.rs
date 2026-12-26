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
            signals: path.join("cache/signals"),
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
    let live = Live::load(s, &key)?;
    let count = std::env::var("QX_PUBLIC_INTERVALS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(3)
        .clamp(1, 360);
    crate::workbench::layered::verify_public_stream(live, count).await
}
