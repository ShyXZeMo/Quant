use super::*;
use crate::{
    jobs::{self, Reservation},
    workbench::{
        catalog::Catalog,
        replay::{Request, parse},
    },
};
use serde_json::json;

async fn fixture(db: &Store, step: u32) -> Result<(Access, Research, String)> {
    let a = Access {
        workspace: "research-auto".into(),
        role: "editor".into(),
    };
    sqlx::query("INSERT INTO workspaces(id) VALUES(?)")
        .bind(&a.workspace)
        .execute(&db.app)
        .await?;
    let revision = Catalog::load(db, &a, None).await?.revision;
    let request: Request = serde_json::from_value(json!({
        "strategy_id":"A3-1","revision":revision,"symbol":"ETH_USDT","sample_seconds":step,
        "start":"2026-09-30T20:00","end":"2026-10-01T00:00"
    }))?;
    let run = Research::resolve(db, &a, &Source::Sample, request, parse("2026-10-02")?).await?;
    let seed = db.reserve_run(&a, &run, true, Reservation::Follow).await?;
    assert!(jobs::once(db).await?);
    assert_eq!(fetch(db, &a, &seed).await?["phase"], "following");
    Ok((a, run, seed))
}

#[tokio::test]
async fn single_close_is_published_exactly_once_even_during_save_and_pause() -> Result<()> {
    for step in [10, 60, 300] {
        let tmp = tempfile::tempdir()?;
        let db = Store::open(tmp.path()).await?;
        let (a, run, seed) = fixture(&db, step).await?;
        let w = i64::from(step);
        let first = run.until + w + PUBLISH_DELAY;
        let before = detail(&db, &a, &seed).await?;
        let samples = before["job"]["result"]["samples"].as_u64().unwrap();
        assert!(!once(&db, first - 1).await?);
        let (one, two) = tokio::try_join!(once(&db, first), once(&db, first))?;
        assert_ne!(one, two);
        assert!(!once(&db, first).await?);
        let after = detail(&db, &a, &seed).await?;
        assert_eq!(after["job"]["start"], run.start);
        assert_eq!(after["job"]["result"]["samples"], samples + 1);
        assert_eq!(after["follow"]["last_count"], 1);
        assert_eq!(after["follow"]["cursor"], run.until + w);
        let pinned = save(&db, &a, &seed).await?;
        let next = first + w;
        // Pause after a worker has downloaded and computed but before it commits.
        let mut stale = claim(&db, next).await?.unwrap();
        let state = stale.state.take();
        let head = read_head(&db, &stale, state).await?;
        let batch = advance(&db, &stale, head, next).await?;
        control(&db, &a, &seed, false).await?;
        assert!(!renew(&db, &stale).await?);
        assert!(!commit(&db, &stale, batch).await?);
        assert!(!once(&db, next).await?);
        control(&db, &a, &seed, true).await?;
        let reopened = Store::open(tmp.path()).await?;
        assert!(once(&reopened, next + 4 * w).await?);
        let latest = detail(&reopened, &a, &seed).await?;
        assert_eq!(latest["follow"]["last_count"], 5);
        assert_eq!(latest["follow"]["added"], 6);
        assert_eq!(latest["job"]["result"]["samples"], samples + 6);
        assert!(!once(&reopened, next + 4 * w).await?);
        // Publication must not shift to the most recent head after waiting in the queue.
        assert!(jobs::once(&reopened).await?);
        let fixed = reopened.report_path(&a, &pinned).await?.unwrap();
        let summary: Summary = crate::storage::read_json(&fixed.join("summary.json"))?;
        assert_eq!(summary.end, run.until + w);
        assert_eq!(summary.samples, samples + 1);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM desk_follow_parts")
            .fetch_one(&db.app)
            .await?;
        assert_eq!(count, 2);
        // An intervening manual rerun never forks the original subscription.
        let another = db.reserve_run(&a, &run, false, Reservation::Once).await?;
        assert_ne!(another, seed);
        assert_eq!(
            db.reserve_run(&a, &run, true, Reservation::Follow).await?,
            seed
        );
        assert_eq!(list(&db, &a).await?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn corrupt_journal_is_not_a_publishable_result() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    let (a, run, id) = fixture(&db, 60).await?;
    assert!(once(&db, run.until + 60 + PUBLISH_DELAY).await?);
    let fixed = save(&db, &a, &id).await?;
    sqlx::query("UPDATE desk_follow_parts SET data=x'00'")
        .execute(&db.app)
        .await?;
    assert!(detail(&db, &a, &id).await.is_err());
    assert!(jobs::once(&db).await?);
    let job = db.job(&a, &fixed).await?.unwrap();
    assert_eq!(job.status, "failed");
    assert_eq!(fetch(&db, &a, &id).await?["added"], 1);
    Ok(())
}
