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
    assert!(first.history.is_none());
    assert!(
        serde_json::to_value(&first)
            .unwrap()
            .get("history")
            .is_none()
    );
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
