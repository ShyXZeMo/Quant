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

#[tokio::test]
async fn compact_restores_ledger_and_identical_reports_but_no_price_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let db = Store::open(&root).await?;
    let access = user(&db, "research", false).await;
    let mut job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let private = db.workspace(&access.workspace).join("inputs");
    let tape = archive::create(
        &private,
        &job.instrument,
        60,
        job.data.bars.iter().cloned().map(Ok),
    )?;
    archive::create(
        &db.public_archives(),
        &job.instrument,
        60,
        job.data.bars.drain(..).map(Ok),
    )?;
    job.data.archive = Some(tape.id.clone());
    let trader = Trader::open(&db, &access.workspace, "account", &job, false, false).await?;
    let ledger = trader.run(&job, None).await?;
    let id = db
        .submit(
            &access,
            Submission {
                job,
                source_revision: None,
                resume_from: None,
            },
        )
        .await?;
    let compact = temp.path().join("compact");
    assert!(
        backup::compact_snapshot(&root, &compact, true)
            .await
            .is_err()
    );
    assert!(!compact.exists());
    assert!(jobs::once(&db).await?);
    let original = db.report_path(&access, &id).await?.unwrap();
    let full = temp.path().join("full");
    let complete = backup::snapshot(&root, &full, true).await?;
    let m = backup::compact_snapshot(&root, &compact, true).await?;
    assert!(m.is_compact() && !complete.is_compact());
    assert!(m.files.contains_key("auth/accounts.sqlite3"));
    assert!(
        m.files
            .keys()
            .all(|p| !p.starts_with("market") && !p.contains("/inputs/"))
    );
    let job_name = format!("workspaces/research/runs/{id}/job.json");
    assert!(!m.files.contains_key(&job_name));
    assert_eq!(
        m.files.keys().filter(|p| p.ends_with("/job.json")).count(),
        1
    );
    assert!(complete.files.contains_key(&job_name));
    assert!(complete.files.contains_key("market.sqlite3"));
    assert!(complete.files.keys().any(|p| p.ends_with("bars.parquet")));
    let restored = temp.path().join("restored");
    backup::restore(&compact, &restored).await?;
    assert_eq!(
        fs::read(root.join(&job_name))?,
        fs::read(restored.join(&job_name))?
    );
    assert!(!restored.join("market.sqlite3").exists());
    assert!(restored.join("TRADING_DISABLED").is_file());
    let clone = Store::open(&restored).await?;
    assert_eq!(clone.execution_views(&access).await?, [ledger]);
    let path = clone.report_path(&access, &id).await?.unwrap();
    quantxzemo::backtest::verify(&path)?;
    for file in fs::read_dir(original)? {
        let file = file?;
        assert_eq!(
            fs::read(file.path())?,
            fs::read(path.join(file.file_name()))?
        );
    }
    let again = temp.path().join("again");
    backup::compact_snapshot(&restored, &again, true).await?;
    backup::verify(&again).await?;
    // A damaged v1 backup must never silently turn into a compact one.
    let archived = complete
        .files
        .keys()
        .find(|p| p.ends_with("bars.parquet"))
        .unwrap();
    fs::remove_file(full.join("data").join(archived))?;
    assert!(backup::verify(&full).await.is_err());
    let summary = m
        .files
        .keys()
        .find(|p| p.ends_with("/summary.json"))
        .unwrap();
    fs::remove_file(compact.join("data").join(summary))?;
    assert!(backup::verify(&compact).await.is_err());
    assert!(private.join(tape.id).join("bars.parquet").is_file());
    Ok(())
}
