#[path = "support/access.rs"]
mod access;
use access::user;
use anyhow::Result;
use quantxzemo::{
    config::Job,
    domain::decode,
    jobs::{self, Submission},
    market::archive,
    storage::{Store, backup},
    trading::Trader,
};
use std::fs;

#[tokio::test]
async fn live_wal_restores_reports_ledger_but_not_credentials_or_old_leases() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("data");
    let db = Store::open(&root).await?;
    let user = user(&db, "research", false).await;
    fs::write(root.join("secret.env"), "do-not-copy")?;
    let mut job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let meta = archive::create(
        &db.public_archives(),
        &job.instrument,
        job.data.interval_secs,
        job.data.bars.drain(..).map(Ok),
    )?;
    job.data.archive = Some(meta.id.clone());
    let t = Trader::open(&db, "research", "account", &job, false, false).await?;
    let report = t.run(&job, None).await?;
    let submit = || Submission {
        job: job.clone(),
        source_revision: None,
        resume_from: None,
    };
    let id = db.submit(&user, submit()).await?;
    assert!(jobs::once(&db).await?);
    let queued = db.submit(&user, submit()).await?;
    let active = db.claim().await?.unwrap();
    assert_eq!(active.id, queued);

    let destination = dir.path().join("backup");
    let restored = dir.path().join("restored");
    assert!(backup::create(&root, &root.join("bad")).await.is_err());
    let result = backup::create(&root, &destination).await?;
    assert!(
        result
            .files
            .keys()
            .all(|k| !k.contains("auth/") && !k.contains("secret"))
    );
    assert!(
        result
            .files
            .contains_key("execution/offline/paper/account/ledger.sqlite3")
    );
    assert!(result.files.keys().any(|k| k.ends_with("trades.parquet")));
    assert!(backup::restore(&destination, &root).await.is_err());
    fs::create_dir(&restored)?;
    backup::restore(&destination, &restored).await?;
    assert!(restored.join("TRADING_DISABLED").is_file());
    assert!(!restored.join("auth").exists());
    let new_db = Store::open(&restored).await?;
    assert!(
        Trader::open(&new_db, "research", "account", &job, false, false)
            .await
            .is_err()
    );
    assert_eq!(new_db.execution_views(&user).await?, [report]);
    let path = new_db.report_path(&user, &id).await?.unwrap();
    quantxzemo::backtest::verify(&path)?;
    assert_eq!(new_db.job(&user, &queued).await?.unwrap().status, "queued");
    assert!(jobs::once(&new_db).await?);
    assert_eq!(
        new_db
            .job(&user, &queued)
            .await?
            .unwrap()
            .summary
            .unwrap()
            .cash,
        1016.379
    );
    assert!(backup::restore(&destination, &restored).await.is_err());
    fs::write(destination.join("data/app.sqlite3"), "broken")?;
    assert!(backup::verify(&destination).await.is_err());
    assert!(
        backup::restore(&destination, &dir.path().join("invalid"))
            .await
            .is_err()
    );
    assert!(!dir.path().join("invalid").exists());
    Ok(())
}

#[tokio::test]
async fn backup_audits_referenced_inputs_and_preserves_workspace_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("data");
    let db = Store::open(&root).await?;
    let user = user(&db, "logs", false).await;
    let mut job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let archive = archive::create(
        &db.workspace("logs").join("inputs"),
        &job.instrument,
        60,
        job.data.bars.drain(..).map(Ok),
    )?;
    job.data.archive = Some(archive.id.clone());
    let trader = Trader::open(&db, "logs", "auth", &job, false, false).await?;
    trader.run(&job, None).await?;
    let id = db
        .submit(
            &user,
            Submission {
                job,
                source_revision: None,
                resume_from: None,
            },
        )
        .await?;
    let valid = dir.path().join("valid");
    let manifest = backup::create(&root, &valid).await?;
    assert!(
        manifest
            .files
            .contains_key(&format!("workspaces/logs/runs/{id}/job.json"))
    );
    assert!(
        manifest
            .files
            .contains_key("execution/offline/paper/auth/ledger.sqlite3")
    );
    assert!(!manifest.files.keys().any(|p| p.starts_with("auth/")));
    let source = db.workspace("logs").join("inputs").join(archive.id);
    fs::rename(&source, dir.path().join("missing"))?;
    let bad = dir.path().join("bad");
    assert!(backup::create(&root, &bad).await.is_err());
    assert!(!bad.exists());
    assert!(
        backup::create(&root, &root.join("output/folder"))
            .await
            .is_err()
    );
    assert!(!root.join("output").exists());
    Ok(())
}
