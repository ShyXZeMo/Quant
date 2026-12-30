//! Isolated launcher contract including a running paper ledger and a
//! credential-free demo account. No test sends a private venue request.
use super::{Store, Value, account, api, call, json, post, read};
use anyhow::Result;
use quantxzemo::{
    storage::backup,
    workbench::{assignments, supervisor::Supervisor},
    workspace::Access,
};
use tokio::time::{Duration, sleep};

fn direct(revision: &Value) -> Value {
    json!({"strategy_id":"A3-1","revision":revision,"symbol":"ETH_USDT","sample_seconds":60,"source":"sample"})
}

#[tokio::test]
async fn direct_snapshots_bind_workspace_account_and_launch_without_reports() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let app = api::router(db.clone(), tmp.path().join("web"));
    let (user, _) = account(&app, "direct-paper").await;
    let (other, _) = account(&app, "direct-view").await;
    let cat = read(&app, &user, "profiles").await;
    let cfg = direct(&cat["revision"]);
    let view = post(&app, &user, "runner/preview", cfg.clone(), true).await;
    assert_eq!(view["result"]["position_mode"], "dual");
    let original = cat["factor_profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "A3-1")
        .unwrap();
    assert_eq!(
        view["result"]["capital"],
        original["rules"]["replay"]["capital_usdt"]
    );
    assert_ne!(
        view["result"]["capital"],
        cat["research_defaults"]["A3-1"]["initial_usdt"]
    );
    let mut invalid = cfg.clone();
    invalid["revision"] = json!(999);
    post(&app, &user, "runner/preview", invalid, false).await;
    let mut allocations = vec![];
    for (venue, budget) in [("gate", 500), ("binance", 600)] {
        let saved = post(
            &app,
            &user,
            "accounts/save",
            json!({"exchange":venue,"environment":"paper","label":venue}),
            true,
        )
        .await;
        allocations.push(
            json!({"account_id":saved["id"],"revision":saved["revision"],"initial_usdt":budget}),
        );
    }
    let request = json!({"direct":cfg,"targets":allocations});
    post(&app, &other, "runner/prepare", request.clone(), false).await;
    let prepared = post(&app, &user, "runner/prepare", request, true).await;
    assert_eq!(prepared.as_array().unwrap().len(), 2);
    let before = read(&app, &user, "runners").await;
    assert_eq!(before["tasks"], json!([]));
    assert_eq!(before["direct_runs"], json!([]));
    let mut targets = vec![];
    for (n, row) in prepared.as_array().unwrap().iter().enumerate() {
        let id = row["job_id"].as_str().unwrap();
        assert!(id.starts_with("direct-"));
        let detail = read(&app, &user, &format!("job?id={id}")).await;
        assert_eq!(detail["direct"], true);
        assert_eq!(
            detail["result"]["capital"].as_f64(),
            allocations[n]["initial_usdt"].as_f64()
        );
        assert_eq!(detail["profile_id"], "A3-1");
        assert_eq!(
            call(
                &app,
                &other,
                "GET",
                &format!("/api/desk/job?id={id}"),
                Value::Null
            )
            .await
            .0,
            404
        );
        targets.push(json!({"job_id":id,"follow":true,"account_id":row["account_id"],"revision":row["revision"]}));
    }
    let mut wrong = targets[0].clone();
    wrong["follow"] = json!(false);
    post(&app, &user, "runner/start", wrong, false).await;
    let mut wrong = targets[1].clone();
    wrong["account_id"] = targets[0]["account_id"].clone();
    post(
        &app,
        &user,
        "runner/batch",
        json!({"targets":[targets[0],wrong]}),
        false,
    )
    .await;
    assert_eq!(read(&app, &user, "runners").await["tasks"], json!([]));
    let tasks = post(
        &app,
        &user,
        "runner/batch",
        json!({"targets":targets}),
        true,
    )
    .await;
    assert_eq!(tasks[0]["direct"], true);
    assert_ne!(tasks[0]["id"], tasks[1]["id"]);
    let rows = read(
        &app,
        &user,
        &format!("runners?job_id={}", tasks[0]["job_id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(rows["selected_task"], tasks[0]["id"]);
    assert_eq!(rows["reports"], json!([]));
    assert_eq!(rows["direct_runs"].as_array().unwrap().len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs")
            .fetch_one(&db.app)
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn direct_paper_ledger_resumes_the_same_boundary_and_restores_disabled() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("store");
    let db = Store::open(&root).await?;
    let app = api::router(db.clone(), root.join("web"));
    let (user, _) = account(&app, "direct-resume").await;
    let cat = read(&app, &user, "profiles").await;
    let cfg = direct(&cat["revision"]);
    let saved = post(
        &app,
        &user,
        "accounts/save",
        json!({"exchange":"gate","environment":"paper","label":"模拟"}),
        true,
    )
    .await;
    let prep = post(
        &app,
        &user,
        "runner/prepare",
        json!({"direct":cfg,"targets":[{"account_id":saved["id"],"revision":1}]}),
        true,
    )
    .await;
    let start =
        json!({"job_id":prep[0]["job_id"],"account_id":saved["id"],"revision":1,"follow":true});
    let supervisor = Supervisor::claim(db.clone()).await?;
    let worker = tokio::spawn(supervisor.serve());
    let mut checkpoints = vec![];
    for _ in 0..2 {
        let task = post(&app, &user, "runner/start", start.clone(), true).await;
        let id = task["id"].as_str().unwrap();
        let mut state = None;
        for _ in 0..240 {
            let row = read(&app, &user, &format!("runners?task_id={id}")).await;
            let t = &row["tasks"][0];
            assert_ne!(t["state"], "failed", "{t}");
            if t["state"] == "running" && !row["activity"].is_null() {
                state = Some(row);
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let row = state.expect("paper session did not activate");
        let anchor: i64 = sqlx::query_scalar(
            "SELECT json_extract(initial_job,'$.data.trade_from') FROM desk_direct",
        )
        .fetch_one(&db.app)
        .await?;
        assert_eq!(row["selected_task"], id);
        checkpoints.push((id.to_string(), anchor));
        post(
            &app,
            &user,
            "runner/stop",
            json!({"task_id":id,"generation":task["generation"]}),
            true,
        )
        .await;
        sleep(Duration::from_millis(450)).await;
    }
    worker.abort();
    assert_eq!(checkpoints[0], checkpoints[1]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs")
            .fetch_one(&db.app)
            .await?,
        0
    );
    let store = tmp.path().join("backup");
    let restored = tmp.path().join("restored");
    backup::create(&root, &store).await?;
    backup::restore(&store, &restored).await?;
    let copy = Store::open(&restored).await?;
    assert!(restored.join("TRADING_DISABLED").is_file());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM desk_tasks")
            .fetch_one(&copy.app)
            .await?,
        "stopped"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT json_extract(initial_job,'$.data.trade_from') FROM desk_direct"
        )
        .fetch_one(&copy.app)
        .await?,
        checkpoints[0].1
    );
    Ok(())
}

#[tokio::test]
async fn direct_remote_restart_needs_fresh_consent_and_a_new_task() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let app = api::router(db.clone(), tmp.path().join("web"));
    let (user, workspace) = account(&app, "direct-demo").await;
    let cat = read(&app, &user, "profiles").await;
    let mut cfg = direct(&cat["revision"]);
    let a = Access {
        workspace: workspace.clone(),
        role: "editor".into(),
    };
    sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,snapshot)
        VALUES('demo',?,'gate','demo','sim','fixture',json_object('checked_at',unixepoch(),'available',100000,'mode','dual','positions',json_array()))")
        .bind(&workspace).execute(&db.app).await?;
    let targets = json!([{"account_id":"demo","revision":1}]);
    post(
        &app,
        &user,
        "runner/prepare",
        json!({"direct":cfg,"targets":targets}),
        false,
    )
    .await;
    cfg["source"] = json!("public");
    let over = post(
        &app,
        &user,
        "runner/prepare",
        json!({"direct":cfg,"targets":[
            {"account_id":"demo","revision":1,"initial_usdt":100000.01}
        ]}),
        false,
    )
    .await;
    assert!(over.to_string().contains("可用 USDT 余额"), "{over}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM desk_direct")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(count, 0);
    let exact = post(
        &app,
        &user,
        "runner/prepare",
        json!({"direct":cfg,"targets":[
            {"account_id":"demo","revision":1,"initial_usdt":100000.0,"max_notional_usdt":150000.0}
        ]}),
        true,
    )
    .await;
    let detail = read(
        &app,
        &user,
        &format!("job?id={}", exact[0]["job_id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(detail["result"]["capital"], 100000.);
    let preview = post(
        &app,
        &user,
        "runner/prepare",
        json!({"direct":cfg,"targets":targets}),
        true,
    )
    .await;
    let id = preview[0]["job_id"].as_str().unwrap();
    // Keep the worker offline and credentials absent. Only the database
    // preflight is exercised here, never the executable network adapter.
    sqlx::query("INSERT INTO desk_runner VALUES(1,unixepoch(),0)")
        .execute(&db.app)
        .await?;
    let launch = |consent: bool| assignments::Start {
        position_change: None,
        account_id: Some("demo".into()),
        revision: Some(1),
        follow: true,
        job_id: id.into(),
        confirmation: consent.then(|| format!("确认模拟盘下单:demo:{id}")),
    };
    assert!(
        assignments::launch(&db, &a, vec![launch(false)])
            .await
            .is_err()
    );
    let first = assignments::launch(&db, &a, vec![launch(true)])
        .await?
        .remove(0);
    let stopped = assignments::stop(
        &db,
        &a,
        assignments::Stop {
            task_id: Some(first.id.clone()),
            generation: Some(first.generation),
            follow: true,
            job_id: None,
        },
    )
    .await?;
    assert_eq!(stopped.state, "reconcile");
    assert!(
        assignments::launch(&db, &a, vec![launch(true)])
            .await
            .is_err()
    );
    sqlx::query("UPDATE desk_tasks SET state='stopped' WHERE id=?")
        .bind(&first.id)
        .execute(&db.app)
        .await?;
    let next = assignments::launch(&db, &a, vec![launch(true)])
        .await?
        .remove(0);
    assert_ne!(first.id, next.id);
    Ok(())
}

#[tokio::test]
async fn isolated_launch_reserves_equity_and_owns_only_its_contract() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let app = api::router(db.clone(), tmp.path().join("web"));
    let (user, workspace) = account(&app, "parallel-demo").await;
    let cat = read(&app, &user, "profiles").await;
    let a = Access {
        workspace,
        role: "editor".into(),
    };
    let base = cat["factor_profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "A3-1")
        .unwrap();
    for (revision, coin) in ["ETH", "BTC", "SOL"].into_iter().enumerate() {
        let mut profile = base.clone();
        profile["id"] = json!(format!("ISO-{coin}"));
        profile["name"] = json!(format!("Isolated {coin}"));
        profile["rules"]["contract"] = json!(format!("{coin}_USDT"));
        profile["margin_mode"] = json!("isolated");
        post(
            &app,
            &user,
            "profiles/save",
            json!({"revision":revision,"profile":profile}),
            true,
        )
        .await;
    }
    let cat = read(&app, &user, "profiles").await;
    // A credential-free demo account. Only the launch heartbeat is simulated.
    sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,snapshot)
        VALUES('demo',?,'gate','demo','demo','fixture',json_object('checked_at',unixepoch(),'available',1000,'equity',1000,'mode','dual','positions',json_array()))")
        .bind(&a.workspace).execute(&db.app).await?;
    sqlx::query("INSERT INTO desk_runner VALUES(1,unixepoch(),0)")
        .execute(&db.app)
        .await?;
    let prepare = |symbol: &str, capital: u32, ok| {
        let mut cfg = direct(&cat["revision"]);
        cfg["source"] = json!("public");
        cfg["symbol"] = json!(symbol);
        cfg["strategy_id"] = json!(format!("ISO-{}", symbol.trim_end_matches("_USDT")));
        post(
            &app,
            &user,
            "runner/prepare",
            json!({"direct":cfg,"targets":[
                {"account_id":"demo","revision":1,"initial_usdt":capital}
            ]}),
            ok,
        )
    };
    let start = |frozen: &Value| {
        let id = frozen[0]["job_id"].as_str().unwrap();
        assignments::launch(
            &db,
            &a,
            vec![assignments::Start {
                account_id: Some("demo".into()),
                revision: Some(1),
                follow: true,
                job_id: id.to_owned(),
                position_change: None,
                confirmation: Some(format!("确认模拟盘下单:demo:{id}")),
            }],
        )
    };
    // Even a preview made when the account was empty must be rechecked at commit.
    let stale = prepare("BTC_USDT", 601, true).await;
    let eth = start(&prepare("ETH_USDT", 400, true).await)
        .await?
        .remove(0);
    assert!(
        start(&stale)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("合计预算")
    );
    sqlx::raw_sql("UPDATE desk_tasks SET state='running';
        UPDATE desk_accounts SET snapshot=json_set(snapshot,'$.available',700,'$.positions',json_array(json_object('symbol','ETH_USDT','margin','isolated')));")
        .execute(&db.app).await?;
    assert!(
        prepare("ETH_USDT", 100, false)
            .await
            .to_string()
            .contains("已有")
    );
    assert!(
        prepare("BTC_USDT", 601, false)
            .await
            .to_string()
            .contains("合计预算")
    );
    let btc = start(&prepare("BTC_USDT", 600, true).await)
        .await?
        .remove(0);
    assert_ne!(eth.id, btc.id);
    let state = read(&app, &user, "runners").await;
    let tasks = state["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    for (symbol, amount) in [("ETH_USDT", 400.), ("BTC_USDT", 600.)] {
        let t = tasks.iter().find(|t| t["symbol"] == symbol).unwrap();
        assert_eq!(t["isolation"], json!({"mode":"dual","budget":amount}));
    }
    let stopped = assignments::stop(
        &db,
        &a,
        assignments::Stop {
            task_id: Some(eth.id),
            generation: Some(eth.generation),
            follow: true,
            job_id: None,
        },
    )
    .await?;
    assert_eq!(stopped.state, "reconcile");
    assert!(
        prepare("SOL_USDT", 100, false)
            .await
            .to_string()
            .contains("合计预算")
    );
    let state: String = sqlx::query_scalar("SELECT state FROM desk_tasks WHERE id=?")
        .bind(&btc.id)
        .fetch_one(&db.app)
        .await?;
    assert_eq!(state, "starting");

    // Two requests may have passed review before either task was inserted.
    // The reservation must be recomputed inside the launch transaction.
    let reset = || {
        sqlx::raw_sql("UPDATE desk_tasks SET state='stopped';
        UPDATE desk_accounts SET snapshot=json_set(snapshot,'$.available',1000,'$.positions',json_array());
        UPDATE desk_runner SET heartbeat=unixepoch();").execute(&db.app)
    };
    reset().await?;
    let eth_400 = prepare("ETH_USDT", 400, true).await;
    let btc_600 = prepare("BTC_USDT", 600, true).await;
    let (e, b) = tokio::join!(start(&eth_400), start(&btc_600));
    assert_eq!((e?.len(), b?.len()), (1, 1));
    reset().await?;
    let (e, b) = tokio::join!(start(&eth_400), start(&stale));
    let rejected = match (e, b) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        _ => panic!("exactly one conflicting allocation must commit"),
    };
    assert!(rejected.to_string().contains("合计预算"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_tasks WHERE state='starting'")
            .fetch_one(&db.app)
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_preserves_report_tasks_dispatch_receipts_and_uniqueness() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    // Build a 0.3.4-shaped workspace in this new temporary database.
    sqlx::raw_sql("DROP TABLE desk_mode_switches;
        DROP TABLE desk_live_reviews;
        DROP TABLE desk_dispatch;
        DROP TABLE desk_tasks;
        DROP TABLE desk_direct;
        CREATE TABLE desk_tasks(
            id TEXT PRIMARY KEY,job_id TEXT NOT NULL REFERENCES desk_runs(job_id),
            workspace TEXT NOT NULL,account_id TEXT NOT NULL,symbol TEXT NOT NULL,
            generation INTEGER,state TEXT,follow INTEGER,touched INTEGER,error TEXT,remote INTEGER,
            FOREIGN KEY(workspace,account_id) REFERENCES desk_accounts(workspace,id));
        CREATE UNIQUE INDEX desk_paper_ledger ON desk_tasks(account_id,job_id) WHERE remote=0;
        CREATE TABLE desk_dispatch(task_id TEXT REFERENCES desk_tasks(id),sequence INTEGER,client_id TEXT UNIQUE,
            state TEXT,request TEXT,response TEXT,created INTEGER,PRIMARY KEY(task_id,sequence));
        INSERT INTO workspaces(id) VALUES('existing');
        INSERT INTO desk_accounts(id,workspace,exchange,environment,label) VALUES('api','existing','gate','demo','old');
        INSERT INTO jobs(id,workspace,name,snapshot_sha256,status,total) VALUES('job','existing','title','test','completed',1);
        INSERT INTO desk_runs(job_id,workspace,request_key,source,metadata) VALUES('job','existing','key','public','{}');
        INSERT INTO desk_tasks VALUES('task','job','existing','api','ETH_USDT',5,'reconcile',1,12345,'pending',1);
        INSERT INTO desk_dispatch VALUES('task',9,'order','accepted','{}','{}',6789);").execute(&db.app).await?;
    db.app.close().await;
    for _ in 0..2 {
        let upgraded = Store::open(tmp.path()).await?;
        let rows = quantxzemo::workbench::paper::list(
            &upgraded,
            &Access {
                workspace: "existing".into(),
                role: "viewer".into(),
            },
        )
        .await?;
        assert_eq!(rows.len(), 1);
        let old = &rows[0];
        assert!(old.remote && !old.direct);
        assert_eq!(old.id, "task");
        assert_eq!(old.job_id, "job");
        assert_eq!(old.state, "reconcile");
        assert_eq!(old.generation, 5);
        assert_eq!(old.touched, 12345);
        assert_eq!(old.error.as_deref(), Some("pending"));
        assert!(old.feed_state.is_none());
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM desk_dispatch WHERE task_id='task' AND sequence=9 AND client_id='order' AND state='accepted' AND created=6789")
            .fetch_one(&upgraded.app).await?;
        assert_eq!(count, 1);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pragma_foreign_key_check")
                .fetch_one(&upgraded.app)
                .await?,
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='desk_paper_ledger'"
            )
            .fetch_one(&upgraded.app)
            .await?,
            1
        );
        assert!(sqlx::query("INSERT INTO desk_tasks (id,workspace,account_id,symbol,follow,state) VALUES('invalid','existing','api','ETH_USDT',1,'stopped')").execute(&upgraded.app).await.is_err());
        upgraded.app.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn latest_failed_attempt_is_scoped_and_removing_it_keeps_audit_rows() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let app = api::router(db.clone(), tmp.path().join("web"));
    let (user, workspace) = account(&app, "retry-owner").await;
    let (other, _) = account(&app, "retry-other").await;
    let a = Access {
        workspace: workspace.clone(),
        role: "editor".into(),
    };
    let viewer = Access {
        workspace: workspace.clone(),
        role: "viewer".into(),
    };
    let cat = read(&app, &user, "profiles").await;
    let mut cfg = direct(&cat["revision"]);
    cfg["source"] = json!("public");
    sqlx::query("INSERT INTO desk_runner VALUES(1,unixepoch(),0)")
        .execute(&db.app)
        .await?;
    for id in ["one", "two"] {
        sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,snapshot)
         VALUES(?,?,'bitget','demo',?,?,json_object('checked_at',unixepoch(),'available',100000,'mode','dual','positions',json_array()))")
            .bind(id).bind(&workspace).bind(id).bind(id).execute(&db.app).await?;
    }
    let mut last = None;
    for (id, leverage, expected) in [("one", 200, 1), ("two", 150, 2), ("one", 150, 2)] {
        let prepared = post(
            &app,
            &user,
            "runner/prepare",
            json!({"direct":cfg,"targets":[{"account_id":id,"revision":1,"leverage":leverage}]}),
            true,
        )
        .await;
        let job = prepared[0]["job_id"].as_str().unwrap();
        let task = assignments::launch(
            &db,
            &a,
            vec![assignments::Start {
                position_change: None,
                account_id: Some(id.into()),
                revision: Some(1),
                follow: true,
                job_id: job.into(),
                confirmation: Some(format!("确认模拟盘下单:{id}:{job}")),
            }],
        )
        .await?
        .remove(0);
        let listed = read(&app, &user, "runners").await;
        assert_eq!(listed["tasks"].as_array().unwrap().len(), expected);
        assert_eq!(listed["direct_runs"].as_array().unwrap().len(), expected);
        assert_eq!(listed["tasks"][0]["id"], task.id);
        let key = json!({"task_id":task.id,"generation":task.generation});
        post(&app, &user, "runner/remove", key.clone(), false).await;
        sqlx::query("UPDATE desk_tasks SET state='failed',error='fixture' WHERE id=?")
            .bind(&task.id)
            .execute(&db.app)
            .await?;
        last = Some(task);
    }
    let task = last.unwrap();
    let key = json!({"task_id":task.id,"generation":task.generation});
    post(&app, &other, "runner/remove", key.clone(), false).await;
    assert!(
        assignments::remove(&db, &viewer, serde_json::from_value(key.clone())?)
            .await
            .is_err()
    );
    post(
        &app,
        &user,
        "runner/remove",
        json!({"task_id":task.id,"generation":task.generation+1}),
        false,
    )
    .await;
    let current = read(&app, &user, "runners").await;
    assert_eq!(current["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(current["tasks"][0]["id"], task.id);
    sqlx::query("UPDATE desk_tasks SET state='reconcile' WHERE id=?")
        .bind(&task.id)
        .execute(&db.app)
        .await?;
    post(&app, &user, "runner/remove", key.clone(), false).await;
    sqlx::query("UPDATE desk_tasks SET state='failed' WHERE id=?")
        .bind(&task.id)
        .execute(&db.app)
        .await?;
    post(&app, &user, "runner/remove", key, true).await;
    let after = read(&app, &user, "runners").await;
    assert_eq!(after["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(after["tasks"][0]["account_id"], "two");
    assert_eq!(after["direct_runs"].as_array().unwrap().len(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM desk_tasks WHERE error='fixture'")
            .fetch_one(&db.app)
            .await?,
        3
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM desk_direct")
            .fetch_one(&db.app)
            .await?,
        3
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM desk_dispatch")
            .fetch_one(&db.app)
            .await?,
        0
    );
    Ok(())
}
