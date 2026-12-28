use super::*;
use crate::workbench::{
    catalog::Catalog,
    replay::{Request, parse},
};
use serde_json::json;

const DAY: i64 = 86400;

#[test]
fn market_progress_does_not_count_a_signal_scan_twice() {
    let p = Preparation::default();
    p.phase("loading");
    p.add(13, 87);
    p.activity("准备指标与参照行情", 0, 0);
    assert_eq!(
        p.snapshot().preview.unwrap().message().as_deref(),
        Some("准备指标与参照行情")
    );
    p.activity("计算策略信号", 0, 100);
    p.scanned(4, 18);
    let status = p.snapshot();
    assert_eq!((status.reused, status.fetched), (13, 87));
    assert_eq!(
        status.preview.unwrap().message().as_deref(),
        Some("计算策略信号 · 22 / 100")
    );
    p.phase("writing");
    assert!(p.snapshot().preview.unwrap().message().is_none());
    let original = Preparation::default();
    original.scanned(3, 12);
    let status = original.snapshot();
    assert_eq!((status.reused, status.fetched), (3, 12));
}

#[test]
fn preheated_input_cannot_show_completed_progress_at_the_trading_window_size() {
    let p = Preparation::default();
    let trading = 8640;
    let total = trading + 27990;
    p.activity("读取 K 线（含预热）", 0, total);
    p.add(8000, 640);
    let work = p.snapshot().preview.unwrap().activity.unwrap();
    assert_eq!((work.done, work.total), (trading, total));
    p.matching(trading, total, trading);
    let work = p.snapshot().preview.unwrap().activity.unwrap();
    assert_eq!((work.done, work.total), (trading, total));
    assert_eq!(work.label, "模拟撮合（含预热）");
    p.matching(total, total, trading);
    assert_eq!(p.snapshot().preview.unwrap().activity.unwrap().done, total);
    p.matching(1, trading, trading);
    let work = p.snapshot().preview.unwrap().activity.unwrap();
    assert_eq!(work.label, "模拟撮合");
    assert_eq!((work.done, work.total), (1, trading));
    let market = p.snapshot();
    assert_eq!((market.reused, market.fetched), (8000, 640));
}

#[test]
fn tails_end_at_the_selected_close_and_work_is_bounded() {
    assert!(windows(0, 12 * 3600, 10).is_empty());
    assert_eq!(windows(0, DAY, 10), [18 * 3600]);
    assert_eq!(windows(0, 7 * DAY, 10), [6 * DAY]);
    let end = 1_766_880_030;
    assert_eq!(
        windows(end - 365 * DAY, end, 10),
        [end - DAY, end - 7 * DAY, end - 30 * DAY]
    );
    for width in [1, 5, 10, 30, 60, 300] {
        for length in [1, 2, 3, 7, 30, 100, 366, 3650] {
            let tails = windows(0, length * DAY, width);
            assert!(tails.windows(2).all(|p| p[1] < p[0]));
            assert!(tails.iter().all(|&at| at > 0 && at % i64::from(width) == 0));
            let overhead: i64 = tails.iter().map(|at| length * DAY - at).sum();
            assert!(overhead * 3 <= length * DAY * 2);
        }
    }
}

#[test]
fn repeated_compaction_keeps_early_months_and_the_deepest_drawdown_visible() {
    let start = 1_766_854_800;
    let mut view = Snapshot {
        start,
        end: start,
        capital: 100.,
        equity: 100.,
        max_drawdown_pct: 0.,
        trades: 0,
        wins: 0,
        fills: 0,
        replaced: false,
        curve: vec![(start, 100.)],
    };
    // An early drawdown inside one bucket followed by a year of dense
    // updates. Keep the peak before the fall, even after a higher peak.
    for h in 1..=365 * 24 {
        let value = match h {
            3 => 110.,
            4 => 52.,
            5 => 130.,
            _ => 100. + (h % 19) as f64,
        };
        view.point(start + h * 3600, value);
        assert!(view.curve.len() <= 160);
        if h % (30 * 24) == 0 {
            assert!(view.curve.windows(2).all(|w| {
                let gap = w[1].0 - w[0].0;
                gap > 0 && gap <= (view.end - start) / 15
            }));
        }
    }
    assert_eq!(view.curve[0], (start, 100.));
    assert!(view.curve.contains(&(start + 3 * 3600, 110.)));
    assert!(view.curve.contains(&(start + 4 * 3600, 52.)));
    assert!(view.curve.contains(&(start + 5 * 3600, 130.)));
    view.point(view.end, 120.);
    assert_eq!(view.curve.last(), Some(&(start + 365 * DAY, 120.)));
    assert!(view.curve.windows(2).all(|w| w[0].0 < w[1].0));
}

#[tokio::test]
async fn temporary_tail_is_recoverable_but_never_an_executable_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let access = Access {
        workspace: "tail-test".into(),
        role: "editor".into(),
    };
    let other = Access {
        workspace: "other-test".into(),
        role: "editor".into(),
    };
    sqlx::query("INSERT INTO workspaces(id) VALUES(?),(?)")
        .bind(&access.workspace)
        .bind(&other.workspace)
        .execute(&db.app)
        .await?;
    let revision = Catalog::load(&db, &access, None).await?.revision;
    let request: Request = serde_json::from_value(json!({
        "strategy_id":"A3-1","revision":revision,"symbol":"ETH_USDT","sample_seconds":60,
        "start":"2025-12-21T00:00","end":"2025-12-28T00:00",
        "research_settings":{"initial_usdt":37.25}
    }))?;
    let run =
        Research::resolve(&db, &access, &Source::Sample, request, parse("2026-01-01")?).await?;
    let id = db.reserve_research(&access, &run, false).await?;
    let lease = db.claim().await?.unwrap();
    let tracker = Preparation::default();
    tracker.phase("checking");
    {
        let window = tracker.temporary(&db, &access)?;
        tracker.change(|v| v.loading_from = Some(run.until - DAY));
        window.phase("loading");
        window.activity("读取 K 线", 0, 1440);
        window.add(720, 36);
        window.loaded(run.until - 756 * 60);
        let state = tracker.snapshot();
        assert_eq!(state.phase.as_deref(), Some("checking"));
        assert_eq!((state.reused, state.fetched), (0, 0));
        let view = state.preview.unwrap();
        assert!(view.loaded_from.is_none());
        assert_eq!(
            view.message().as_deref(),
            Some("预览 · 读取 K 线 · 756 / 1440")
        );
        window.activity("计算策略信号", 0, 1440);
        window.scanned(1, 15);
        assert_eq!(
            tracker.snapshot().preview.unwrap().activity.unwrap().done,
            16
        );
    }
    // A writer may already be in the middle of a renewal. The tail
    // computation must finish without opening a second write transaction.
    let renewal = db.app.begin_with("BEGIN IMMEDIATE").await?;
    prepare(&db, &access, &lease, &run, &tracker).await?;
    renewal.rollback().await?;
    let state = tracker.snapshot();
    assert_eq!((state.reused, state.fetched), (0, 0));
    let preview = state.preview.unwrap();
    assert!(
        preview.latest.is_some() && preview.activity.is_none() && preview.loading_from.is_none()
    );
    assert!(
        db.job(&access, &id)
            .await?
            .unwrap()
            .market
            .unwrap()
            .preview
            .is_none()
    );
    assert!(super::super::research::heartbeat(&db, &lease, tracker.snapshot()).await?);
    let reopened = Store::open(dir.path()).await?;
    let view = reopened.job(&access, &id).await?.unwrap();
    let mut snapshot = view.market.unwrap().preview.context("缺少独立预览")?;
    let shown = snapshot.latest.as_ref().unwrap();
    assert_eq!(
        (shown.start, shown.end, shown.capital),
        (run.until - DAY, run.until, 37.25)
    );
    assert!(shown.curve.len() >= 2 && shown.curve.len() <= 160);
    assert_eq!(shown.curve[0], (shown.start, shown.capital));
    assert_eq!(*shown.curve.last().unwrap(), (run.until, shown.equity));
    assert!(view.summary.is_none() && reopened.report_path(&access, &id).await?.is_none());
    assert!(reopened.job(&other, &id).await?.is_none());
    assert!(!lease.path(&db).exists() && !db.workspace(&access.workspace).join("inputs").exists());
    assert_eq!(
        std::fs::read_dir(db.workspace(&access.workspace).join("cache"))?.count(),
        0
    );
    snapshot.running = snapshot.latest.clone();
    for i in 1..10000 {
        let curve = snapshot.running.as_mut().unwrap();
        curve.point(
            run.until + i,
            if i == 151 {
                999.
            } else if i == 170 {
                -100.
            } else {
                10.
            },
        );
        assert!(curve.curve.len() <= 160);
    }
    let points = &snapshot.running.as_ref().unwrap().curve;
    assert!(
        points.contains(&(run.until + 151, 999.)) && points.contains(&(run.until + 170, -100.))
    );
    assert!(points.windows(2).all(|p| p[0].0 < p[1].0));
    publish(&db, &lease, &snapshot).await?;
    let current = db
        .job(&access, &id)
        .await?
        .unwrap()
        .market
        .unwrap()
        .preview
        .unwrap();
    assert!(current.running.is_some() && current.latest.is_some());
    sqlx::query("UPDATE jobs SET lease_until=unixepoch()-1 WHERE id=?")
        .bind(&id)
        .execute(&db.app)
        .await?;
    let next = db.claim().await?.unwrap();
    assert_ne!(next.attempt, lease.attempt);
    publish(&db, &lease, &snapshot).await?;
    assert!(
        db.job(&access, &id)
            .await?
            .unwrap()
            .market
            .unwrap()
            .preview
            .is_none()
    );
    publish(&db, &next, &snapshot).await?;
    assert!(db.cancel(&access, &id).await?);
    publish(&db, &next, &snapshot).await?;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM desk_replay_progress")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(left, 0);

    // The final result has exactly the same tape and balances as a
    // direct chronological run with no previews or intermediate state.
    let submitted = db.reserve_research(&access, &run, false).await?;
    assert!(crate::jobs::once(&db).await?);
    let final_job = db.job_snapshot(&access, &submitted).await?;
    let official = db.job(&access, &submitted).await?.unwrap();
    let archive = db.archive_root(&access.workspace, final_job.data.archive.as_deref())?;
    let control = backtest::run(
        &final_job,
        &archive,
        &dir.path().join("control"),
        None,
        |_, _| Ok(()),
    )?;
    assert_eq!(official.summary.as_ref(), Some(&control));
    assert_eq!((control.start, control.end), (run.from, run.until));
    assert!(official.market.unwrap().preview.is_none());
    Ok(())
}
