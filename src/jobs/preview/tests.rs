use super::*;
use crate::workbench::{
    catalog::Catalog,
    replay::{Request, Research, parse},
    tape::Source,
};
use serde_json::json;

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

#[tokio::test]
async fn replay_is_an_isolated_append_only_prefix_and_never_an_executable_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let access = Access {
        workspace: "timeline-test".into(),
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
    let start = run.from;
    let (mut tape, folder) = timeline::Tape::new(
        &db.workspace(&access.workspace).join("cache"),
        "ETH_USDT",
        10,
        start,
        run.until,
        60,
    )?;
    let bar = |ts, close| crate::domain::Bar {
        ts,
        open: 100.,
        high: 102.,
        low: 98.,
        close,
        volume: 1.,
        ..Default::default()
    };
    let fill = crate::engine::Fill {
        order_id: 1,
        signal_at: start,
        at: start + 60,
        visible_at: start + 60,
        action: crate::engine::Action::Open,
        side: crate::domain::Side::Long,
        reason: crate::engine::Reason::Signal,
        lots: 1,
        remaining: 0,
        units: 1.,
        price: 101.,
        fee: 0.3,
        realized: 0.,
        trade_net: None,
        cash: 36.95,
    };
    use backtest::Observation::*;
    tape.accept(Close(bar(start, 99.)), &tracker)?;
    tape.accept(Fill(&fill), &tracker)?;
    tape.accept(Close(bar(start + 60, 101.)), &tracker)?;
    let snapshot = tracker.snapshot().preview.context("缺少回测进度")?;
    publish(&db, &lease, &snapshot).await?;
    let query = |after| Query {
        id: id.clone(),
        stream: folder
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        after,
    };
    let first = read(&db, &access, query(0)).await?;
    assert_eq!(first["head"]["bars"], 1);
    assert_eq!(first["head"]["fills"], 0);
    assert_eq!(first["head"]["end"], start + 60);
    assert_eq!(
        first["events"],
        json!([[start as f64, 100., 102., 98., 101., 1.]])
    );
    assert!(read(&db, &other, query(0)).await?.is_null());
    assert!(read(&db, &access, query(1)).await.is_err());
    let after = first["head"]["bytes"].as_u64().unwrap();
    tape.accept(Close(bar(start + 120, 102.)), &tracker)?;
    tape.publish(&tracker)?;
    // Unpublished bytes in a separate worker cannot escape its committed prefix.
    assert_eq!(read(&db, &access, query(0)).await?, first);
    let snapshot = tracker.snapshot().preview.unwrap();
    publish(&db, &lease, &snapshot).await?;
    let next = read(&db, &access, query(after)).await?;
    assert_eq!(next["head"]["fills"], 1);
    assert_eq!(next["events"][0][0], (start + 60) as f64);
    assert_eq!(next["events"][1]["ts"], start + 60);
    assert_eq!(next["events"][1]["trade_id"], 1);
    assert_eq!(next["events"][1]["price"], 101.);
    assert!(db.report_path(&access, &id).await?.is_none());
    assert!(db.job(&access, &id).await?.unwrap().summary.is_none());
    sqlx::query("UPDATE jobs SET lease_until=unixepoch()-1 WHERE id=?")
        .bind(&id)
        .execute(&db.app)
        .await?;
    assert!(read(&db, &access, query(0)).await?.is_null());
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
    assert!(read(&db, &access, query(0)).await?.is_null());
    drop(tape);
    let temp = folder.path().to_path_buf();
    drop(folder);
    assert!(!temp.exists());

    // The final result has exactly the same tape and balances as a
    // direct chronological run with no chart or intermediate state.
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

#[test]
fn grouped_candles_never_include_data_after_the_last_close() -> Result<()> {
    use backtest::Observation::Close;
    let root = tempfile::tempdir()?;
    let p = Preparation::default();
    let (mut tape, _dir) = timeline::Tape::new(root.path(), "BTC_USDT", 2, 0, 86400 * 42, 10)?;
    for i in 1..=31 {
        let price = 100. + i as f64;
        tape.accept(
            Close(crate::domain::Bar {
                ts: i * 10,
                open: price - 1.,
                high: price,
                low: price - 1.,
                close: price,
                volume: 1.,
                ..Default::default()
            }),
            &p,
        )?;
        if i == 29 {
            let head = serde_json::to_value(&tape.head)?;
            assert_eq!(head["step"], 300);
            assert_eq!(head["bars"], 0);
            assert_eq!(head["partial"], json!([0., 100., 129., 100., 129., 29.]));
        }
    }
    let head = serde_json::to_value(&tape.head)?;
    assert_eq!(head["bars"], 1);
    assert_eq!(head["partial"], json!([300., 130., 131., 130., 131., 1.]));
    assert_eq!(head["end"], 310);
    assert!(head.get("equity").is_none());
    Ok(())
}
