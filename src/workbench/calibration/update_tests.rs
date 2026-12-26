use super::super::tests::{END, profile, seed};
use super::*;
use crate::domain::Bar;

fn batch(from: i64, n: i64) -> Batch {
    let at = |i| Bar {
        ts: from + 60 * i,
        open: 100.,
        high: 101.,
        low: 99.,
        close: 100.,
        volume: 12.,
        ..Default::default()
    };
    Batch {
        start: from,
        openings: None,
        bars: (1..=n).map(at).collect(),
        marks: (0..=n).map(at).collect(),
        funding: vec![],
    }
}

#[test]
fn restart_appends_only_the_missing_range_and_rejects_rollback_or_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed(root);
    let mut c = compile(&profile()).unwrap();
    let data = Bundle::open(root, &c).unwrap();
    let key = archive::key(&c, &data).unwrap();
    let cache = root.join("cache");
    let base = archive::build(
        &data,
        &mut c,
        &cache,
        &root.join("signals"),
        &Preparation::default(),
    )
    .unwrap();
    let dir = cache.join(&key);
    let mut state = State::load(&dir, &base, None).unwrap();
    let mut continuous = State::load(&dir, &base, None).unwrap();
    let candles = (1..=3)
        .map(|n| [(END + 300 * n) as f64, 100., 101., 99., 100., 60.])
        .collect::<Vec<_>>();
    continuous.market.five = candles.clone();
    continuous.append(&c, batch(END, 15)).unwrap();
    state.market.five = candles[..2].to_vec();
    state.append(&c, batch(END, 10)).unwrap();
    persist(&dir, &key, &state, None).unwrap();
    assert!(Head::read(&dir, "other-source").is_err());
    let first = Head::read(&dir, &key).unwrap().unwrap();
    assert_eq!(first.view(&base)["appended"], 10);
    let mut resumed = State::load(&dir, &base, Some(&first)).unwrap();
    assert!(resumed.append(&c, batch(END, 5)).is_err());
    resumed.market.five.push(candles[2]);
    resumed.append(&c, batch(END + 600, 5)).unwrap();
    assert_eq!(
        serde_json::to_value(&continuous).unwrap(),
        serde_json::to_value(&resumed).unwrap()
    );
    let second = persist(&dir, &key, &resumed, Some(&first)).unwrap();
    assert_eq!(second.view(&base)["appended"], 15);
    assert_eq!(second.at, END + 900);
    assert!(!dir.join(format!("{}.gz", first.digest)).exists());
    fs::write(dir.join(format!("{}.gz", second.digest)), b"partial").unwrap();
    assert!(State::load(&dir, &base, Some(&second)).is_err());
}

#[test]
fn interrupted_inputs_do_not_move_the_published_cursor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed(root);
    let mut c = compile(&profile()).unwrap();
    let data = Bundle::open(root, &c).unwrap();
    let key = archive::key(&c, &data).unwrap();
    let cache = root.join("cache");
    let base = archive::build(
        &data,
        &mut c,
        &cache,
        &root.join("signals"),
        &Preparation::default(),
    )
    .unwrap();
    let dir = cache.join(&key);
    let mut state = State::load(&dir, &base, None).unwrap();
    let mut partial = batch(END, 5);
    partial.marks[3].ts += 60;
    assert!(state.append(&c, partial).is_err());
    assert!(Head::read(&dir, &key).unwrap().is_none());
    let mut state = State::load(&dir, &base, None).unwrap();
    assert_eq!(state.cursor.last, END);
    state.market.five = vec![[(END + 900) as f64, 100., 101., 99., 100., 60.]];
    state.append(&c, batch(END + 600, 5)).unwrap();
    assert_eq!(state.gaps, [[END, END + 600]]);
    assert_eq!(state.cursor.progress.samples, base.progress.samples + 5);
    assert!(state.cursor.current.is_none());
    fs::write(dir.join("state.json"), b"{}").unwrap();
    assert!(State::load(&dir, &base, None).is_err());
}

#[test]
fn chart_uses_verified_admissions_on_the_confirmation_clock_and_never_the_unfiltered_trigger()
-> Result<()> {
    use super::super::tests::T;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let data_path = root.join("datasets/Lab");
    seed(&data_path);
    fs::write(
        root.join("library.json"),
        br#"{"profiles":[],"datasets":["Lab"]}"#,
    )?;
    let mut c = compile(&profile())?;
    let data = Bundle::open(&data_path, &c)?;
    let cache = root.join("cache");
    let signals = root.join("signals");
    let read = |start, end, venue: &str| {
        directions::Query {
            venue: venue.into(),
            symbol: "ETH_USDT".into(),
            profile: profile(),
            start,
            end,
        }
        .read(root, &signals)
    };
    assert!(read(T, END, "gate").is_err());
    let base = archive::build(&data, &mut c, &cache, &signals, &Preparation::default())?;
    let all = read(T, END, "gate")?;
    let rows = all["rows"].as_array().unwrap();
    let file = signals.join(&base.source.archive).join("signals.json");
    let records: Vec<super::super::stream::Decision> = decode(&fs::read(&file)?)?;
    assert!(rows.len() > 1);
    assert_eq!(rows.len(), records.len());
    for (tag, record) in rows.iter().zip(records) {
        assert_eq!(
            *tag,
            json!({"ts":record.stop_at,"pulse":record.entry.id,
            "side":record.entry.side,"price":record.entry.quote})
        );
    }
    let middle = rows[1]["ts"].as_f64().unwrap().floor() as i64;
    let mut split = read(T, middle, "gate")?["rows"].as_array().unwrap().clone();
    split.extend_from_slice(read(middle, END, "gate")?["rows"].as_array().unwrap());
    assert_eq!(split, *rows);
    assert!(read(T, END, "okx").is_err());
    let now = read(END, END + 300, "gate")?;
    assert_eq!(now["coverage"], json!([[T, END]]));
    assert_eq!(now["latest_ts"], rows.last().unwrap()["ts"]);
    assert!(now["rows"].as_array().unwrap().is_empty());
    let key = archive::key(&c, &data)?;
    let dir = cache.join(&key);
    let mut state = State::load(&dir, &base, None)?;
    state.market.five = (1..=6)
        .map(|n| [(END + 300 * n) as f64, 100., 101., 99., 100., 60.])
        .collect();
    state.append(&c, batch(END, 30))?;
    let head = persist(&dir, &key, &state, None)?;
    let more = read(END, END + 1800, "gate")?;
    assert_eq!(more["coverage"], json!([[T, END], [END, END + 1800]]));
    assert!(!more["rows"].as_array().unwrap().is_empty());
    assert_eq!(read(T, END, "gate")?["rows"], all["rows"]);
    // Reading pre-upgrade headers must not turn absent markers into
    // continuous, verified history. No state should be rewritten by a read.
    let mut legacy = serde_json::to_value(&head)?;
    legacy.as_object_mut().unwrap().remove("history");
    fs::write(dir.join("latest.json"), serde_json::to_vec(&legacy)?)?;
    let old = Head::read(&dir, &key)?.unwrap();
    let _ = State::load(&dir, &base, Some(&old))?;
    assert_eq!(
        read(END, END + 1800, "gate")?["coverage"],
        json!([[T, END]])
    );
    // Before an upgrade the learner had advanced without a chart journal.
    // A separate replay can restore it without altering the live checkpoint.
    let history = dir.join("history");
    fs::create_dir_all(&history)?;
    state.history.covered(directions::Replayed {
        start: END,
        end: END + 1800,
        seconds: 60,
        marks: 300,
        prints: false,
    });
    persist(&history, &key, &state, None)?;
    let repaired = read(END, END + 1800, "gate")?;
    assert_eq!(repaired["rows"], more["rows"]);
    assert_eq!(repaired["history_repair"]["state"], "complete");
    assert_eq!(repaired["replayed"][0]["marks"], 300);
    assert_eq!(Head::read(&dir, &key)?.unwrap().digest, old.digest);
    assert!(Head::read(&dir, &key)?.unwrap().history.is_none());
    // A partial outage uses reconstructed evidence inside the gap only.
    let mut partial = serde_json::to_value(&head)?;
    partial["gaps"] = json!([[END + 300, END + 710], [END + 800, END + 1200]]);
    fs::write(dir.join("latest.json"), serde_json::to_vec(&partial)?)?;
    let merged = read(END, END + 1800, "gate")?;
    assert_eq!(merged["rows"], more["rows"]);
    assert_eq!(merged["replayed"][0]["end"], END + 710);
    assert_eq!(merged["replayed"][1]["start"], END + 800);
    assert_eq!(merged["replayed"].as_array().unwrap().len(), 2);
    partial["gaps"] = json!([[END + 300, END + 700], [END + 680, END + 1200]]);
    fs::write(dir.join("latest.json"), serde_json::to_vec(&partial)?)?;
    assert!(read(END, END + 1800, "gate").is_err());
    fs::write(dir.join("latest.json"), serde_json::to_vec(&head)?)?;
    assert_eq!(read(END, END + 1800, "gate")?["replayed"], json!([]));
    fs::write(&file, "[]")?;
    assert!(read(T, END, "gate").is_err());
    Ok(())
}
