use super::*;
use quantxzemo::{
    storage::{backup, read_json},
    workspace::Access,
};

fn args(cat: &Value, profile: &str, step: u32) -> Value {
    json!({"symbol":"ETH_USDT","exchange":"gate","strategy_id":profile,"revision":cat["revision"],
        "start":"2026-10-01T00:00","end":"2026-10-02T00:00","sample_seconds":step})
}
async fn change(app: &Router, who: &str, id: &str, action: &str) -> Value {
    post(
        app,
        who,
        "follow/control",
        json!({"id":id,"action":action}),
        true,
    )
    .await
}

#[tokio::test]
async fn resumes_after_restart_and_published_steps_match_an_independent_full_run() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db.clone(), dir.path().join("web"));
    let (who, workspace) = account(&app, "auto-research").await;
    let access = Access {
        workspace,
        role: "editor".into(),
    };
    let cat = read(&app, &who, "profiles").await;
    for (strategy, step) in [("A3-1", 10), ("D2-1", 60), ("ETH-A1", 60)] {
        let mut input = args(&cat, strategy, step);
        let (f, other) = tokio::join!(
            post(&app, &who, "follow", input.clone(), true),
            post(&app, &who, "follow", input.clone(), true)
        );
        assert_eq!(f["id"], other["id"]);
        let seed = f["id"].as_str().unwrap();
        let path = format!("follow?id={seed}");
        assert_eq!(f["phase"], "queued");
        assert!(jobs::once(&db).await?);
        let initial = read(&app, &who, &path).await;
        assert_eq!(
            initial["follow"]["phase"], "following",
            "{}",
            initial["follow"]
        );
        assert_eq!(initial["follow"]["added"], 0);
        let prefix = read(&app, &who, &format!("job?id={seed}")).await;
        assert_eq!(
            initial["job"]["result"]["order_fills"],
            prefix["result"]["order_fills"]
        );
        assert!(jobs::once(&db).await?);
        let next = read(&app, &who, &path).await;
        assert_eq!(next["follow"]["added"], 2048, "{}", next["follow"]);
        assert_eq!(next["job"]["start"], input["start"]);
        let reopened = Store::open(dir.path()).await?;
        assert!(jobs::once(&reopened).await?);
        let live = read(&app, &who, &path).await;
        assert_eq!(live["follow"]["added"], 4096, "{}", live["follow"]);
        assert_eq!(
            live["job"]["result"]["samples"].as_u64().unwrap()
                - prefix["result"]["samples"].as_u64().unwrap(),
            4096
        );
        let saved = change(&app, &who, seed, "save").await;
        assert_eq!(change(&app, &who, seed, "save").await, saved);
        let export = saved["id"].as_str().unwrap();
        assert!(jobs::once(&db).await?);
        let frozen = read(&app, &who, &format!("job?id={export}")).await;
        assert_eq!(frozen["status"], "done", "{}", frozen["error"]);
        assert_eq!(frozen["market"]["fetched"], 0);
        assert!(jobs::once(&db).await?);
        let paused = change(&app, &who, seed, "pause").await;
        assert_eq!(paused["added"], 6144);
        assert!(!jobs::once(&db).await?);
        input["end"] = frozen["end"].clone();
        let signals = live["job"]["result"]["raw_candidates"].as_u64().unwrap();
        let first = prefix["result"]["raw_candidates"].as_u64().unwrap();
        for before in [signals, signals.min(first + 4), first.min(81)] {
            let url = |id: &str| format!("job/evidence?id={id}&before={before}");
            let history = read(&app, &who, &url(live["job"]["id"].as_str().unwrap())).await;
            let existing = read(&app, &who, &url(export)).await;
            assert_eq!(history, existing, "pinned signals {strategy}");
        }
        let test = post(&app, &who, "backtest", input, true).await;
        let test_id = test["id"].as_str().unwrap();
        assert_ne!(export, test_id);
        assert!(jobs::once(&db).await?);
        let independent = read(&app, &who, &format!("job?id={test_id}")).await;
        assert_eq!(independent["status"], "done");
        for key in [
            "ending",
            "return_pct",
            "trades",
            "order_fills",
            "signals",
            "max_drawdown_pct",
            "fees",
            "long_lots",
            "short_lots",
            "raw_candidates",
            "orders",
            "fills",
            "cash",
        ] {
            assert_eq!(
                live["job"]["result"][key], independent["result"][key],
                "{strategy} / {key}"
            );
        }
        assert_eq!(
            frozen["result"], independent["result"],
            "fixed report for {strategy}"
        );
        let report = db.report_path(&access, export).await?.unwrap();
        let other = db.report_path(&access, test_id).await?.unwrap();
        for file in [
            "summary.json",
            "checkpoint.json",
            "preview.json",
            "job.json",
        ] {
            let first: Value = read_json(&report.join(file))?;
            let second: Value = read_json(&other.join(file))?;
            assert!(first == second, "{strategy} / {file}");
        }
        assert_eq!(prefix, read(&app, &who, &format!("job?id={seed}")).await);
    }
    Ok(())
}

#[tokio::test]
async fn isolation_pause_lease_recovery_and_backups() -> Result<()> {
    let root = tempfile::tempdir()?;
    let out = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (who, _) = account(&app, "continuous").await;
    let (other, _) = account(&app, "other-follow").await;
    let cat = read(&app, &who, "profiles").await;
    let f = post(&app, &who, "follow", args(&cat, "A3-1", 60), true).await;
    let id = f["id"].as_str().unwrap();
    assert_eq!(read(&app, &other, "follows").await["follows"], json!([]));
    for action in ["pause", "resume", "save"] {
        post(
            &app,
            &other,
            "follow/control",
            json!({"id":id,"action":action}),
            false,
        )
        .await;
    }
    assert!(
        !call(
            &app,
            &other,
            "GET",
            &format!("/api/desk/follow?id={id}"),
            Value::Null
        )
        .await
        .0
        .is_success()
    );
    assert!(jobs::once(&db).await?);
    post(&app, &who, "jobs/delete", json!({"id":id}), false).await;
    sqlx::query("UPDATE desk_follows SET lease='lost',lease_until=unixepoch()+30")
        .execute(&db.app)
        .await?;
    assert!(!jobs::once(&db).await?);
    sqlx::query("UPDATE desk_follows SET lease_until=unixepoch()-1")
        .execute(&db.app)
        .await?;
    assert!(jobs::once(&db).await?);
    let p = change(&app, &who, id, "pause").await;
    assert_eq!(p["phase"], "paused");
    assert_eq!(p["added"], 2048);
    assert!(!jobs::once(&db).await?);
    change(&app, &who, id, "resume").await;
    let backup_dir = out.path().join("saved");
    let restore_dir = out.path().join("restored");
    backup::snapshot(root.path(), &backup_dir, true).await?;
    backup::restore(&backup_dir, &restore_dir).await?;
    let restored = Store::open(&restore_dir).await?;
    assert!(jobs::once(&restored).await?);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT added FROM desk_follows")
            .fetch_one(&restored.app)
            .await?,
        4096
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs")
            .fetch_one(&restored.app)
            .await?,
        1
    );
    sqlx::query("UPDATE desk_follows SET state=x'00'")
        .execute(&db.app)
        .await?;
    assert!(jobs::once(&db).await?);
    let status = read(&app, &who, "follows").await;
    let failed = &status["follows"][0];
    assert_eq!(failed["added"], 2048);
    assert!(failed["error"].as_str().unwrap().contains("校验失败"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_follow_parts")
            .fetch_one(&db.app)
            .await?,
        1
    );
    Ok(())
}
