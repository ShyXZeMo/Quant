use anyhow::Result;
use quantxzemo::{
    config::Job,
    domain::decode,
    jobs::{self, Submission},
    storage::{Store, assets::Change},
    workspace::path_id,
};

#[path = "support/access.rs"]
mod access;
use access::user;
fn submission() -> Submission {
    Submission {
        job: decode(include_bytes!("../examples/rising.json")).unwrap(),
        source_revision: None,
        resume_from: None,
    }
}

#[tokio::test]
async fn version_and_draft_are_independent_and_optimistic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let a = user(&db, "one", false).await;
    let b = user(&db, "two", false).await;
    let r = user(&db, "one", true).await;
    let job: Job = submission().job;
    let id = job.strategy.id.clone();
    let mut change = Change {
        base: 0,
        name: job.strategy.name.clone(),
        content: serde_json::to_value(&job.strategy)?,
    };
    assert!(db.save(&r, "strategy", &id, false, &change).await.is_err());
    assert_eq!(db.save(&a, "strategy", &id, false, &change).await?, Some(1));
    assert_eq!(db.save(&a, "strategy", &id, false, &change).await?, None);
    change.content["groups"]["long"]["rows"][0]["formula"] = "unfinished(".into();
    assert_eq!(db.save(&a, "strategy", &id, true, &change).await?, Some(1));
    assert_ne!(
        db.document(&r, "strategy", &id, false, None)
            .await?
            .unwrap()
            .content,
        change.content
    );
    assert_eq!(db.catalog(&a).await?.len(), 2);
    assert!(db.catalog(&b).await?.is_empty());
    assert!(
        db.document(&b, "strategy", &id, true, None)
            .await?
            .is_none()
    );
    assert!(!db.discard(&b, "strategy", &id, 1).await?);
    let mut bad = submission();
    bad.job.strategy.leverage = 2;
    bad.source_revision = Some(1);
    assert!(db.submit(&a, bad).await.is_err());
    assert!(!path_id("ONE"));
    assert!(!path_id("con"));
    Ok(())
}

#[tokio::test]
async fn published_inputs_bind_costs_and_data_and_respect_private_archives() -> Result<()> {
    use quantxzemo::{market::archive, storage::backup};
    let root = tempfile::tempdir()?;
    let dir = root.path().join("data");
    let db = Store::open(&dir).await?;
    let a = user(&db, "one", false).await;
    let b = user(&db, "two", false).await;
    let mut input = submission();
    input.job.simulation.fee_bps = 9.5;
    let job = &mut input.job;
    let private = db.workspace(&a.workspace).join("inputs");
    let archive = archive::create(
        &private,
        &job.instrument,
        job.data.interval_secs,
        job.data.bars.drain(..).map(Ok),
    )?;
    job.data.archive = Some(archive.id.clone());
    let id = job.strategy.id.clone();
    let change = Change {
        base: 0,
        name: job.strategy.name.clone(),
        content: serde_json::to_value(&job)?,
    };
    assert!(db.save(&b, "strategy", &id, false, &change).await.is_err());
    assert_eq!(db.save(&a, "strategy", &id, false, &change).await?, Some(1));
    let doc = db
        .document(&a, "strategy", &id, false, Some(1))
        .await?
        .unwrap();
    assert_eq!(doc.content, change.content);
    let folder = private.join(archive.id);
    std::fs::rename(&folder, root.path().join("removed"))?;
    assert!(
        backup::create(&dir, &root.path().join("incomplete"))
            .await
            .is_err()
    );
    std::fs::rename(root.path().join("removed"), &folder)?;
    backup::create(&dir, &root.path().join("complete")).await?;
    input.source_revision = Some(1);
    let mut changed = submission();
    changed.source_revision = input.source_revision;
    changed.job = input.job.clone();
    changed.job.simulation.fee_bps = 0.;
    assert!(db.submit(&a, changed).await.is_err());
    db.submit(&a, input).await?;
    Ok(())
}

#[tokio::test]
async fn worker_fairness_expiry_cancel_and_ownership() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let a = user(&db, "alpha", false).await;
    let b = user(&db, "beta", false).await;
    let first = db.submit(&a, submission()).await?;
    let second = db.submit(&a, submission()).await?;
    let third = db.submit(&b, submission()).await?;
    let old = db.claim().await?.unwrap();
    assert_eq!(old.id, first);
    assert!(db.claim().await?.is_none());
    assert!(!db.cancel(&b, &first).await?);
    sqlx::query("UPDATE jobs SET lease_until=0 WHERE id=?")
        .bind(&first)
        .execute(&db.app)
        .await?;
    let next = db.claim().await?.unwrap();
    assert_eq!(next.id, third);
    assert!(db.cancel(&b, &third).await?);
    assert!(!db.renew(&next, 2).await?);
    let restarted = Store::open(dir.path()).await?;
    assert!(jobs::once(&restarted).await?);
    assert!(!db.finish(&old, Err(anyhow::anyhow!("stale"))).await?);
    let row = db.job(&a, &first).await?.unwrap();
    assert_eq!(row.status, "completed", "{:?}", row.error);
    assert_eq!(row.summary.unwrap().cash, 1016.379);
    assert!(
        !db.report_path(&a, &first)
            .await?
            .unwrap()
            .ends_with(&old.attempt)
    );
    assert!(db.report_path(&b, &first).await?.is_none());
    assert!(db.job(&b, &first).await?.is_none());
    assert_eq!(db.jobs(&b).await?.len(), 1);
    assert!(db.cancel(&a, &second).await?);
    assert!(!jobs::once(&db).await?);
    Ok(())
}
