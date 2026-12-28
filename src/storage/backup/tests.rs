use super::*;
use crate::{
    storage::Store,
    workbench::{calibration::tests::profile, replay::Research},
    workspace::Access,
};
use serde_json::json;

async fn desk(root: &Path) -> Result<(Store, Access)> {
    let db = Store::open(root).await?;
    let access = Access {
        workspace: "backup-test".into(),
        role: "editor".into(),
    };
    sqlx::query("INSERT INTO workspaces(id) VALUES(?)")
        .bind(&access.workspace)
        .execute(&db.app)
        .await?;
    Ok((db, access))
}

fn request() -> Result<Research> {
    Ok(serde_json::from_value(json!({
        "exchange":"gate", "symbol":"ETH_USDT", "profile":profile(),
        "source":format!("derived-{}", "a".repeat(64)), "signal_source":"gate",
        "from":1704067200, "until":1704078000, "sample_seconds":60,
        "start":"2024-01-01T00:00", "end":"2024-01-01T03:00",
        "research_settings":{}, "rolling_snapshot":false
    }))?)
}

#[tokio::test]
async fn failed_and_cancelled_signal_requests_survive_upgrade_without_requeue() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("site");
    let (db, access) = desk(&root).await?;
    let run = request()?;
    let mut ids = Vec::new();
    for error in ["trade history 400", "mark history 500", "mark history 500"] {
        let id = db.reserve_research(&access, &run, false).await?;
        let lease = db.claim().await?.unwrap();
        assert_eq!(lease.id, id);
        sqlx::query("UPDATE desk_market_jobs SET phase='loading',fetched=31 WHERE job_id=?")
            .bind(&id)
            .execute(&db.app)
            .await?;
        assert!(db.finish(&lease, Err(anyhow::anyhow!(error))).await?);
        ids.push(id);
    }
    let cancelled = db.reserve_research(&access, &run, false).await?;
    assert!(db.cancel(&access, &cancelled).await?);
    ids.push(cancelled);

    let copy = tmp.path().join("snapshot");
    let guard = lock(&root, true)?;
    let manifest = before_update(&root, &copy, &guard).await?;
    drop(guard);
    assert!(manifest.files.contains_key(ACCOUNTS));
    assert!(!manifest.files.keys().any(|k| k.contains("/runs/")));
    let restored = tmp.path().join("restored");
    restore(&copy, &restored).await?;
    assert!(restored.join("TRADING_DISABLED").is_file());
    let other = Store::open(&restored).await?;
    assert!(other.claim().await?.is_none());
    assert_eq!(other.jobs(&access).await?.len(), ids.len());
    for id in &ids {
        let original = db.job(&access, id).await?.unwrap();
        let row = other.job(&access, id).await?.unwrap();
        assert_eq!(
            serde_json::to_value(&row)?,
            serde_json::to_value(&original)?
        );
        let raw: String = sqlx::query_scalar("SELECT metadata FROM desk_runs WHERE job_id=?")
            .bind(id)
            .fetch_one(&other.app)
            .await?;
        assert_eq!(raw, serde_json::to_string(&run)?);
    }
    let retry = other.reserve_research(&access, &run, true).await?;
    assert!(!ids.contains(&retry));
    assert_eq!(other.claim().await?.unwrap().id, retry);
    Ok(())
}

#[tokio::test]
async fn private_preparation_must_be_terminal_and_intact_before_backup() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("data");
    let (db, access) = desk(&root).await?;
    let out = tmp.path().join("snapshot");
    let id = db.reserve_research(&access, &request()?, false).await?;
    assert!(
        create(&root, &out)
            .await
            .unwrap_err()
            .to_string()
            .contains(&id)
    );
    let lease = db.claim().await?.unwrap();
    assert!(
        create(&root, &out)
            .await
            .unwrap_err()
            .to_string()
            .contains(&id)
    );
    assert!(db.cancel(&access, &lease.id).await?);
    assert!(!out.exists());
    create(&root, &out).await?;
    let bad = tmp.path().join("bad");
    for change in [
        "lease_until=unixepoch()+30",
        "lease_until=NULL,finished=NULL",
        "finished=unixepoch(),status='completed'",
    ] {
        sqlx::query(&format!("UPDATE jobs SET {change} WHERE id=?"))
            .bind(&id)
            .execute(&db.app)
            .await?;
        assert!(create(&root, &bad).await.is_err());
        assert!(!bad.exists());
    }
    sqlx::query("UPDATE jobs SET status='cancelled' WHERE id=?")
        .bind(&id)
        .execute(&db.app)
        .await?;
    sqlx::query("UPDATE desk_runs SET metadata=json_set(metadata,'$.until',0) WHERE job_id=?")
        .bind(&id)
        .execute(&db.app)
        .await?;
    let err = create(&root, &bad).await.unwrap_err();
    assert!(err.to_string().contains("行情准备任务输入异常"));
    assert!(!bad.exists());
    Ok(())
}

#[tokio::test]
async fn stopped_binance_download_is_not_a_missing_private_archive() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("site");
    let (db, access) = desk(&root).await?;
    let mut run = request()?;
    run.profile = crate::workbench::catalog::Catalog::default()
        .find("A3-1")
        .unwrap()
        .clone();
    run.signal_source = None;
    run.exchange = "binance".into();
    run.source = "binance-daily".into();
    let failed = db.reserve_research(&access, &run, false).await?;
    let lease = db.claim().await?.unwrap();
    assert_eq!(lease.id, failed);
    assert!(
        db.finish(&lease, Err(anyhow::anyhow!("missing metrics")))
            .await?
    );
    let cancelled = db.reserve_research(&access, &run, false).await?;
    assert!(db.cancel(&access, &cancelled).await?);
    let out = tmp.path().join("snapshot");
    let guard = lock(&root, true)?;
    before_update(&root, &out, &guard).await?;
    drop(guard);
    verify(&out).await?;
    let restored = tmp.path().join("restored");
    restore(&out, &restored).await?;
    let copy = Store::open(&restored).await?;
    assert!(copy.claim().await?.is_none());
    for id in [failed, cancelled] {
        let before = db.job(&access, &id).await?.unwrap();
        let after = copy.job(&access, &id).await?.unwrap();
        assert_eq!(serde_json::to_value(before)?, serde_json::to_value(after)?);
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_print_request_does_not_exempt_missing_market_archives() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("data");
    let (db, access) = desk(&root).await?;
    let mut run = request()?;
    run.signal_source = None;
    let graph = run.profile.as_object_mut().unwrap();
    graph.remove("projection");
    graph.remove("components");
    run.source = format!("ticks-Verified-{}", "a".repeat(64));
    let ticks = db.reserve_research(&access, &run, false).await?;
    let out = tmp.path().join("safe");
    assert!(create(&root, &out).await.is_err());
    assert!(db.cancel(&access, &ticks).await?);
    create(&root, &out).await?;
    verify(&out).await?;

    run.source = "b".repeat(64);
    let missing = db.reserve_research(&access, &run, false).await?;
    assert!(db.cancel(&access, &missing).await?);
    let bad = tmp.path().join("bad");
    let err = create(&root, &bad).await.unwrap_err();
    assert!(
        err.to_string()
            .contains(&format!("待准备任务缺少所选归档 {missing}"))
    );
    assert!(!bad.exists());
    Ok(())
}
