use super::{Router, Store, Value, account, api, call, jobs, json};
use anyhow::Result;
use axum::http::StatusCode;

async fn read(app: &Router, who: &str, path: &str) -> Value {
    let (status, data) = call(app, who, "GET", &format!("/api/desk/{path}"), Value::Null).await;
    assert_eq!(status, 200, "{path} {data}");
    data
}
async fn post(app: &Router, who: &str, path: &str, input: Value, success: bool) -> Value {
    let (status, data) = call(app, who, "POST", &format!("/api/desk/{path}"), input).await;
    assert_eq!(status.is_success(), success, "{path} {status} {data}");
    assert!(!status.is_server_error(), "{path} {data}");
    data
}
async fn report(app: &Router, db: &Store, who: &str, p: Value) -> String {
    let job=post(app,who,"backtest",json!({"symbol":"ETH_USDT","profile":p,"start":"2025-01-01","end":"2025-01-02","sample_seconds":60}),true).await;
    assert!(jobs::once(db).await.unwrap());
    let id = job["id"].as_str().unwrap();
    let r = read(app, who, &format!("job/status?id={id}")).await;
    assert_eq!(r["status"], "done", "{r}");
    assert!(r.get("profile").is_none());
    id.to_owned()
}

#[tokio::test]
async fn market_views_preserve_the_selected_venue_without_converting_sample_bars_to_prints()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db, dir.path().join("web"));
    let (who, _) = account(&app, "market-views").await;
    for venue in ["gate", "bitget", "okx", "binance"] {
        let catalog = read(&app, &who, &format!("symbols?exchange={venue}")).await;
        let prices = read(&app, &who, &format!("terminal/prices?exchange={venue}")).await;
        let trades = read(
            &app,
            &who,
            &format!("terminal/prints?exchange={venue}&symbol=ETH_USDT&ts=1704067200"),
        )
        .await;
        for item in [&catalog, &prices, &trades] {
            assert_eq!(item["exchange"], venue);
        }
        assert_eq!(catalog["fallback"], false);
        assert_eq!(catalog["symbols"].as_array().unwrap().len(), 3);
        assert!(prices["prices"]["ETH_USDT"].as_f64().unwrap() > 0.);
        assert_eq!(trades["rows"], json!([]));
        assert_eq!(trades["complete"], false);
    }
    for route in ["symbols", "terminal/prices", "terminal/prints"] {
        let (status, _) = call(
            &app,
            &who,
            "GET",
            &format!("/api/desk/{route}?exchange=invalid&ts=1704067200"),
            Value::Null,
        )
        .await;
        assert!(status.is_client_error());
    }
    Ok(())
}

#[tokio::test]
async fn failed_refresh_revokes_readiness_but_keeps_private_identity() -> Result<()> {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db.clone(), dir.path().join("web"));
    let (user, workspace) = account(&app, "gate-refresh").await;
    let (other, _) = account(&app, "other-view").await;
    // No credential_ref. Verification must stop before accessing a vault or venue.
    sqlx::query("INSERT INTO desk_accounts (id,workspace,exchange,environment,label,verified_id,snapshot)
        VALUES('testid',?,'gate','live','demo','opaque-fixture',json_object('checked_at',unixepoch()))")
        .bind(&workspace).execute(&db.app).await?;
    for (who, rev, cleared) in [(&other, 1, false), (&user, 2, false), (&user, 1, true)] {
        let payload = json!({"id":"testid","revision":rev});
        let req = Request::post("/api/desk/accounts/verify")
            .header("host", "127.0.0.1")
            .header("origin", "http://127.0.0.1")
            .header("cookie", who)
            .header("x-quantxzemo", "1")
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))?;
        assert_eq!(
            app.clone().oneshot(req).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let row = read(&app, &user, "accounts").await;
        assert_eq!(row["accounts"][0]["snapshot"].is_null(), cleared);
        assert!(!row.to_string().contains("opaque-fixture"));
        let bound: String =
            sqlx::query_scalar("SELECT verified_id FROM desk_accounts WHERE id='testid'")
                .fetch_one(&db.app)
                .await?;
        assert_eq!(bound, "opaque-fixture");
    }
    assert!(!dir.path().join("vault").exists());
    Ok(())
}

#[tokio::test]
async fn credential_inputs_never_echo_and_require_a_local_or_https_origin() -> Result<()> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db, dir.path().join("web"));
    let (user, _) = account(&app, "venue-test").await;
    let token = "fixture-value-never-store";
    let values = json!({"key":token,"secret":token,"passphrase":token});
    let payload =
        json!({"exchange":"okx","label":"测试账户","environment":"live","credentials":values});
    // Do not contact a venue or create an OS credential. Exercise rejection
    // before storage, then check the database and the serialized output.
    for (host, origin, field) in [
        ("desk.invalid", "http://desk.invalid", values.clone()),
        (
            "127.0.0.1",
            "http://127.0.0.1",
            json!({"key":token,"secret":[],"passphrase":token}),
        ),
        (
            "localhost",
            "http://localhost",
            json!({"key":token,"secret":token}),
        ),
        (
            "desk.invalid",
            "https://desk.invalid",
            json!({"key":token,"secret":token,"unexpected":token}),
        ),
    ] {
        let mut body = payload.clone();
        body["credentials"] = field;
        let req = Request::post("/api/desk/accounts/save")
            .header("host", host)
            .header("origin", origin)
            .header("cookie", &user)
            .header("x-quantxzemo", "1")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let reply = app.clone().oneshot(req).await?;
        assert!(reply.status().is_client_error());
        let text = String::from_utf8(to_bytes(reply.into_body(), 4096).await?.to_vec())?;
        assert!(!text.contains(token));
    }
    let missing = post(&app, &user, "accounts/save", payload, false).await;
    assert!(!missing.to_string().contains(token));
    let out = read(&app, &user, "accounts").await;
    assert_eq!(out["accounts"], json!([]));
    assert_eq!(out["live_enabled"], false);
    assert!(!dir.path().join("vault").exists());
    Ok(())
}

#[tokio::test]
async fn launch_options_compare_the_actual_profile_not_the_global_revision() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (user, _) = account(&app, "version-selection").await;
    let catalog = read(&app, &user, "profiles").await;
    let mut strategy = catalog["factor_profiles"][0].clone();
    let id = report(&app, &db, &user, strategy.clone()).await;
    let path = format!("runners?job_id={id}");
    assert_eq!(
        read(&app, &user, &path).await["reports"][0]["matches_current"],
        true
    );
    post(
        &app,
        &user,
        "profiles/activate",
        json!({"revision":0,"id":strategy["id"]}),
        true,
    )
    .await;
    assert_eq!(
        read(&app, &user, &path).await["reports"][0]["matches_current"],
        true
    );
    strategy["rules"]["leverage"] = json!(5);
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":1,"profile":strategy}),
        true,
    )
    .await;
    let history = format!(
        "profiles/versions?strategy_id={}",
        strategy["id"].as_str().unwrap()
    );
    let versions = read(&app, &user, &history).await;
    assert_eq!(versions.as_array().unwrap().len(), 2);
    assert_eq!(versions[0]["revision"], 2);
    assert_eq!(versions[1]["revision"], 0);
    let (other, _) = account(&app, "separate-history").await;
    assert_eq!(read(&app, &other, &history).await, json!([versions[1]]));
    let old = read(&app, &user, &path).await;
    assert_eq!(old["reports"][0]["id"], id);
    assert_eq!(old["reports"][0]["matches_current"], false);
    assert!(old["tasks"].as_array().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn history_filters_before_paging_restores_one_profile_and_preserves_the_ledger() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (user, _) = account(&app, "history-owner").await;
    let (other, _) = account(&app, "history-peer").await;
    let catalog = read(&app, &user, "profiles").await;
    let mut old = catalog["factor_profiles"][0].clone();
    old["id"] = json!("history-check");
    old["name"] = json!("Earliest draft");
    let id = report(&app, &db, &user, old.clone()).await;
    let first = read(&app, &user, &format!("job?id={id}")).await;
    let hash = first["strategy_fingerprint"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    let mut current = old.clone();
    current["name"] = json!("Newer settings");
    current["rules"]["leverage"] = json!(4);
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":0,"profile":current}),
        true,
    )
    .await;
    let mut sibling = catalog["factor_profiles"][1].clone();
    sibling["name"] = json!("Keep this edit");
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":1,"profile":sibling}),
        true,
    )
    .await;
    let job = post(
        &app,
        &user,
        "backtest",
        json!({"symbol":"ETH_USDT","strategy_id":"history-check","revision":2,
        "start":"2025-01-01","end":"2025-01-02","sample_seconds":60}),
        true,
    )
    .await;
    assert!(jobs::once(&db).await?);
    assert_eq!(job["revision"], 2);
    assert_ne!(job["strategy_fingerprint"], hash);
    let versions = format!("job/versions?id={id}");
    let results = read(&app, &user, &versions).await;
    assert_eq!(results["jobs"].as_array().unwrap().len(), 2);
    assert_eq!(results["jobs"][1]["strategy_fingerprint"], hash);
    assert_eq!(
        read(&app, &other, "jobs?q=Earliest").await["research_jobs"],
        json!([])
    );
    assert_eq!(
        call(
            &app,
            &other,
            "GET",
            &format!("/api/desk/{versions}"),
            Value::Null
        )
        .await
        .0,
        404
    );
    post(
        &app,
        &other,
        "job/restore-profile",
        json!({"id":id,"revision":0}),
        false,
    )
    .await;
    let restored = post(
        &app,
        &user,
        "job/restore-profile",
        json!({"id":id,"revision":2}),
        true,
    )
    .await;
    assert_eq!(restored["revision"], 3);
    assert_eq!(restored["strategy_fingerprint"], hash);
    post(
        &app,
        &user,
        "job/restore-profile",
        json!({"id":job["id"],"revision":2}),
        false,
    )
    .await;
    let after = read(&app, &user, "profiles").await;
    assert!(
        after["factor_profiles"]
            .as_array()
            .unwrap()
            .contains(&sibling)
    );
    assert!(after["factor_profiles"].as_array().unwrap().contains(&old));
    assert_eq!(after["active"]["id"], catalog["active"]["id"]);
    let repeat = post(&app, &user, "job/rerun", json!({"id":job["id"]}), true).await;
    assert_ne!(repeat["id"], job["id"]);
    assert_eq!(repeat["strategy_fingerprint"], job["strategy_fingerprint"]);
    assert_eq!(repeat["revision"], 2);
    assert!(jobs::once(&db).await?);
    let acc = post(
        &app,
        &user,
        "accounts/save",
        json!({"label":"样例账本","exchange":"gate","environment":"paper"}),
        true,
    )
    .await;
    let task = post(
        &app,
        &user,
        "runner/start",
        json!({"account_id":acc["id"],"revision":1,"job_id":id,"follow":true}),
        true,
    )
    .await;
    let batch = json!({"ids":[job["id"],id]});
    post(&app, &user, "jobs/delete", batch.clone(), false).await;
    assert_eq!(
        read(&app, &user, &versions).await["jobs"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    post(
        &app,
        &user,
        "runner/stop",
        json!({"task_id":task["id"],"generation":task["generation"]}),
        true,
    )
    .await;
    let mut running = Value::Null;
    for n in 0..9 {
        let mut p = current.clone();
        p["name"] = json!(format!("Waiting {n}"));
        running=post(&app,&user,"backtest",json!({"profile":p,"symbol":"ETH_USDT","start":"2025-01-01","end":"2025-01-02","sample_seconds":60}),true).await;
    }
    let recent = read(&app, &user, "jobs").await;
    assert_eq!(recent["has_more"], true);
    assert_eq!(recent["research_jobs"].as_array().unwrap().len(), 8);
    let past = read(
        &app,
        &user,
        "jobs?q=EARLIEST+eth_usdt+2025-01-01&status=done",
    )
    .await;
    assert_eq!(past["research_jobs"][0]["id"], id);
    assert_eq!(past["has_more"], false);
    assert_eq!(
        read(&app, &user, "jobs?q=waiting&status=active&offset=8").await["research_jobs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let filter = format!("jobs?strategy_id=history-check&version={hash}");
    assert_eq!(
        read(&app, &user, &filter).await["research_jobs"][0]["id"],
        id
    );
    post(
        &app,
        &user,
        "jobs/delete",
        json!({"ids":[id,running["id"]]}),
        false,
    )
    .await;
    post(&app, &other, "jobs/delete", batch.clone(), false).await;
    post(&app, &user, "jobs/delete", batch, true).await;
    assert_eq!(read(&app, &user, &filter).await["research_jobs"], json!([]));
    post(
        &app,
        &user,
        "job/restore-profile",
        json!({"id":id,"revision":3}),
        false,
    )
    .await;
    let path = "runner/history?strategy_id=history-check";
    let list = read(&app, &user, path).await;
    assert_eq!(list["tasks"][0]["strategy_fingerprint"], hash);
    let path = format!("{path}&task_id={}", task["id"].as_str().unwrap());
    assert_eq!(read(&app, &user, &path).await["task_id"], task["id"]);
    for (who, p) in [
        (&other, path.clone()),
        (&user, path.replace("history-check", "another-id")),
    ] {
        assert_eq!(
            call(&app, who, "GET", &format!("/api/desk/{p}"), Value::Null)
                .await
                .0,
            404
        );
    }
    Ok(())
}

#[tokio::test]
async fn history_amount_is_per_request_and_does_not_replace_launch_capital() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (who, _) = account(&app, "history-equity").await;
    let catalog = read(&app, &who, "profiles").await;
    let strategy = catalog["factor_profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "A3-1")
        .unwrap();
    let original = &strategy["rules"]["replay"]["capital_usdt"];
    let default_id = report(&app, &db, &who, strategy.clone()).await;
    let request = json!({"symbol":"ETH_USDT","profile":strategy,"start":"2025-01-01","end":"2025-01-02",
        "sample_seconds":60,"research_settings":{"initial_usdt":37.25}});
    let job = post(&app, &who, "backtest", request, true).await;
    let custom_id = job["id"].as_str().unwrap();
    assert_ne!(default_id, custom_id);
    assert!(jobs::once(&db).await?);
    for (id, capital) in [(default_id.as_str(), 10.), (custom_id, 37.25)] {
        let entry = read(&app, &who, &format!("job?id={id}")).await;
        assert_eq!(entry["result"]["capital"], capital);
        assert_eq!(&entry["result"]["strategy_capital"], original);
        assert_eq!(
            &entry["profile"]["rules"]["replay"]["capital_usdt"],
            original
        );
    }
    assert_eq!(read(&app, &who, "profiles").await, catalog);
    Ok(())
}

#[tokio::test]
async fn preparing_reuses_frozen_tapes_without_sharing_account_state() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (user, workspace) = account(&app, "allocations").await;
    let (other, _) = account(&app, "unrelated").await;
    let catalog = read(&app, &user, "profiles").await;
    let id = report(&app, &db, &user, catalog["factor_profiles"][0].clone()).await;
    let mut targets = vec![];
    for (index, (exchange, capital)) in [("gate", 500), ("gate", 500), ("okx", 500), ("okx", 600)]
        .iter()
        .enumerate()
    {
        let saved = post(
            &app,
            &user,
            "accounts/save",
            json!({"label":format!("账户{index}"),"exchange":exchange,"environment":"paper"}),
            true,
        )
        .await;
        targets.push(json!({"account_id":saved["id"],"revision":1,"initial_usdt":capital}));
    }
    let input = json!({"job_id":id,"targets":targets});
    post(&app, &other, "runner/prepare", input.clone(), false).await;
    let prepared = post(&app, &user, "runner/prepare", input.clone(), true).await;
    assert_eq!(prepared[0]["job_id"], prepared[1]["job_id"]);
    assert_ne!(prepared[0]["account_id"], prepared[1]["account_id"]);
    assert_ne!(prepared[0]["job_id"], prepared[2]["job_id"]);
    assert_ne!(prepared[2]["job_id"], prepared[3]["job_id"]);
    assert_eq!(
        post(&app, &user, "runner/prepare", input.clone(), true).await,
        prepared
    );
    assert_eq!(read(&app, &user, "runners").await["tasks"], json!([]));
    let file = |job: &str| db.runs(&workspace).join(job).join("job.json");
    let read_job =
        |job: &str| -> Result<Value> { Ok(serde_json::from_slice(&std::fs::read(file(job))?)?) };
    let gate = read_job(&id)?;
    let first = read_job(prepared[0]["job_id"].as_str().unwrap())?;
    let second = read_job(prepared[2]["job_id"].as_str().unwrap())?;
    let third = read_job(prepared[3]["job_id"].as_str().unwrap())?;
    assert_eq!(gate["data"], first["data"]);
    assert_eq!(second["data"], third["data"]);
    assert_ne!(first["data"]["archive"], second["data"]["archive"]);
    assert_eq!(third["simulation"]["capital"], 600.0);
    let mut changed = std::fs::read(file(&id))?;
    changed.push(b' ');
    std::fs::write(file(&id), changed)?;
    post(&app, &user, "runner/prepare", input, false).await;
    Ok(())
}

#[tokio::test]
async fn same_report_can_run_on_two_accounts_with_independent_generations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (user, _) = account(&app, "terminal").await;
    let (other, _) = account(&app, "unrelated").await;
    let catalog = read(&app, &user, "profiles").await;
    let id = report(&app, &db, &user, catalog["factor_profiles"][0].clone()).await;
    let mut targets = vec![];
    for (index, exchange) in ["gate", "gate", "okx"].iter().enumerate() {
        let saved = post(
            &app,
            &user,
            "accounts/save",
            json!({"label":format!("模拟账户{index}"),"exchange":exchange,"environment":"paper"}),
            true,
        )
        .await;
        assert!(saved.get("credential_ref").is_none());
        targets.push(json!({"account_id":saved["id"],"revision":1,"job_id":id,"follow":true}));
    }
    let batch = json!({"targets":&targets[..2]});
    assert_eq!(read(&app, &other, "accounts").await["accounts"], json!([]));
    post(&app, &other, "runner/start", targets[0].clone(), false).await;
    post(
        &app,
        &user,
        "runner/batch",
        json!({"targets":targets}),
        false,
    )
    .await;
    assert_eq!(
        read(&app, &user, "runners").await["tasks"],
        json!([]),
        "跨平台依据错误时不应启动部分任务"
    );
    let running = post(&app, &user, "runner/batch", batch.clone(), true).await;
    assert_ne!(running[0]["id"], running[1]["id"]);
    post(&app, &user, "runner/batch", batch, false).await;
    post(&app, &user, "jobs/delete", json!({"id":id}), false).await;
    post(
        &app,
        &user,
        "accounts/remove",
        json!({"id":targets[0]["account_id"],"revision":1}),
        false,
    )
    .await;
    let stop = json!({"task_id":running[0]["id"],"generation":running[0]["generation"]});
    post(&app, &other, "runner/stop", stop.clone(), false).await;
    post(&app, &user, "runner/stop", json!({"job_id":id}), false).await;
    post(&app, &user, "runner/stop", stop.clone(), true).await;
    let tasks = read(&app, &user, "runners").await;
    assert_eq!(tasks["tasks"][0]["state"], "starting");
    assert_eq!(tasks["tasks"][0]["account_id"], targets[1]["account_id"]);
    let resumed = post(&app, &user, "runner/start", targets[0].clone(), true).await;
    assert_eq!(resumed["id"], running[0]["id"]);
    assert_ne!(resumed["generation"], running[0]["generation"]);
    post(&app, &user, "runner/stop", stop, false).await;
    let path = format!(
        "/api/desk/runners?task_id={}",
        resumed["id"].as_str().unwrap()
    );
    assert_eq!(
        call(&app, &other, "GET", &path, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
async fn malformed_rules_are_rejected_and_evidence_pages_remain_private() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (user, _) = account(&app, "editor").await;
    let (other, _) = account(&app, "other").await;
    let mut profile = read(&app, &user, "profiles").await["factor_profiles"][0].take();
    profile["id"] = json!("desk-copy");
    let p = &mut profile["rules"];
    p["groups"]["long"]["rows"][0]["formula"] = json!("unknown_data(\"");
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":0,"profile":profile}),
        false,
    )
    .await;
    let p = &mut profile["rules"];
    p["groups"]["long"]["rows"] = json!([{"formula":"price > 0","weight":1}]);
    p["groups"]["short"]["rows"] = json!([{"formula":"price < 0","weight":1}]);
    p["first"] = json!(false);
    p["timing"] = json!("intrabar");
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":0,"profile":profile}),
        true,
    )
    .await;
    post(
        &app,
        &user,
        "profiles/save",
        json!({"revision":0,"profile":profile}),
        false,
    )
    .await;
    let id = report(&app, &db, &user, profile).await;
    let record = read(&app, &user, &format!("job?id={id}")).await;
    let result = &record["result"];
    let count = result["raw_candidates"].as_u64().unwrap();
    assert!(count > 200, "{count}");
    let last = result["signals"].as_array().unwrap();
    assert_eq!(last.len(), 200);
    let path = format!("job/evidence?id={id}&before={}", count - 200);
    let earlier = read(&app, &user, &path).await;
    assert_eq!(earlier["total"], count);
    assert!(
        earlier["signals"].as_array().unwrap().last().unwrap()["ts"].as_i64()
            < last[0]["ts"].as_i64()
    );
    assert_eq!(
        call(
            &app,
            &other,
            "GET",
            &format!("/api/desk/{path}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let start = last[0]["ts"].as_i64().unwrap();
    let stop = last[2]["ts"].as_i64().unwrap();
    let window = format!("job/signals?id={id}&start={start}&end={stop}");
    let markers = read(&app, &user, &window).await;
    assert_eq!(markers["recorded"], true);
    assert_eq!(markers["rows"].as_array().unwrap().len(), 2);
    for (i, m) in markers["rows"].as_array().unwrap().iter().enumerate() {
        let s = &last[i + 1];
        assert_eq!(m["ts"], s["ts"]);
        assert_eq!(m["reason"], s["evidence"]["reason"]);
        assert_eq!(m["price"], s["evidence"]["price"]);
        assert_eq!(m["ordered"], !s["evidence"]["order"].is_null());
    }
    assert_eq!(
        call(
            &app,
            &other,
            "GET",
            &format!("/api/desk/{window}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    // An authenticated restore must support pagination beyond the inline
    // report preview without copying any credentials, vault or sessions.
    use quantxzemo::storage::backup;
    let out = tempfile::tempdir()?;
    let portable = out.path().join("portable");
    let restore = out.path().join("restore");
    std::fs::create_dir_all(root.path().join("vault"))?;
    std::fs::write(root.path().join("vault/example"), b"synthetic only")?;
    std::fs::write(root.path().join("auth/venue.key"), [0x42; 32])?;
    let backup = backup::snapshot(root.path(), &portable, true).await?;
    assert!(backup.files.keys().any(|k| k.ends_with("evidence.parquet")));
    assert!(
        !backup
            .files
            .keys()
            .any(|k| k.starts_with("vault/") || k.ends_with("venue.key"))
    );
    backup::restore(&portable, &restore).await?;
    let restored = api::router(Store::open(&restore).await?, restore.join("web"));
    assert_eq!(
        call(&restored, &user, "GET", "/api/me", Value::Null)
            .await
            .0,
        401
    );
    let (fresh, _) = super::user_session(&restored, "editor", "login").await;
    assert_eq!(read(&restored, &fresh, &path).await, earlier);
    assert_eq!(read(&restored, &fresh, &window).await, markers);
    let accounts = read(&restored, &fresh, "accounts").await;
    assert_eq!(accounts["live_enabled"], false);
    assert_eq!(accounts["runner_online"], false);
    Ok(())
}

#[tokio::test]
async fn full_history_uses_the_tape_boundary_without_row_or_year_caps() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db.clone(), dir.path().join("web"));
    let (who, _) = account(&app, "history-range").await;
    let catalog = read(&app, &who, "profiles").await;
    for step in [10, 60] {
        let mut request = json!({"exchange":"gate","symbol":"ETH_USDT","strategy_id":"A3-1",
            "revision":catalog["revision"],"sample_seconds":step,"end":"2025-01-01T00:00"});
        let range = post(&app, &who, "range", request.clone(), true).await;
        assert_eq!(range["start"], "2019-01-01T00:00");
        assert_eq!(range["end"], request["end"]);
        assert_eq!(range["sample_seconds"], step);
        request["start"] = range["start"].clone();
        request["lookup_only"] = json!(true);
        let lookup = post(&app, &who, "backtest", request.clone(), true).await;
        assert_eq!(lookup["status"], "no_report");
        request["start"] = json!("2018-12-31T23:59");
        post(&app, &who, "backtest", request, false).await;
    }
    assert!(!jobs::once(&db).await?);
    Ok(())
}

#[path = "direct.rs"]
mod direct;

#[path = "consent.rs"]
mod consent;

#[tokio::test]
async fn background_market_queue_survives_disconnect_reuses_tapes_and_restores() -> Result<()> {
    let root = tempfile::tempdir()?;
    let out = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let app = api::router(db.clone(), root.path().join("web"));
    let (who, workspace) = account(&app, "preparation").await;
    let (second, _) = account(&app, "unrelated").await;
    let cat = read(&app, &who, "profiles").await;
    let args = json!({"symbol":"ETH_USDT","exchange":"gate","strategy_id":"A3-1","revision":cat["revision"],
        "start":"2025-01-01","end":"2025-01-02","sample_seconds":60});
    let (left, right) = tokio::join!(
        post(&app, &who, "backtest", args.clone(), true),
        post(&app, &who, "backtest", args.clone(), true)
    );
    assert_eq!(left["id"], right["id"]);
    let id = left["id"].as_str().unwrap();
    assert_eq!(left["market"]["phase"], "waiting");
    assert!(!db.runs(&workspace).join(id).join("job.json").exists());
    assert!(!db.workspace(&workspace).join("inputs").exists());
    assert_eq!(
        read(&app, &second, "jobs").await["research_jobs"],
        json!([])
    );
    let backup = out.path().join("pending");
    let restored = out.path().join("restored");
    quantxzemo::storage::backup::snapshot(root.path(), &backup, true).await?;
    quantxzemo::storage::backup::restore(&backup, &restored).await?;
    let other = Store::open(&restored).await?;
    assert!(jobs::once(&other).await?);
    let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=?")
        .bind(id)
        .fetch_one(&other.app)
        .await?;
    assert_eq!(status, "completed");
    let abandoned = db.claim().await?.unwrap();
    sqlx::query("UPDATE jobs SET lease_until=unixepoch()-1 WHERE id=?")
        .bind(&abandoned.id)
        .execute(&db.app)
        .await?;
    assert!(jobs::once(&db).await?);
    let get = |id: &str| format!("job/status?id={id}");
    let done = read(&app, &who, &get(id)).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["market"]["phase"], Value::Null);
    let mut variant = args.clone();
    variant["research_settings"] = json!({"initial_usdt":720.0});
    let submitted = post(&app, &who, "backtest", variant, true).await;
    let another = submitted["id"].as_str().unwrap();
    assert_ne!(id, another);
    assert!(jobs::once(&db).await?);
    let cached = read(&app, &who, &get(another)).await;
    assert_eq!(cached["status"], "done", "{cached}");
    assert_eq!(cached["market"]["fetched"], 0);
    assert_eq!(cached["market"]["reused"], 1440);
    let job = |key: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&std::fs::read(
            db.runs(&workspace).join(key).join("job.json"),
        )?)?)
    };
    assert_eq!(job(id)?["data"], job(another)?["data"]);
    let pending = post(&app, &who, "backtest", args, true).await;
    let cancelled = post(&app, &who, "jobs/cancel", json!({"id":pending["id"]}), true).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert!(!jobs::once(&db).await?);
    quantxzemo::storage::backup::snapshot(root.path(), &out.path().join("cancelled"), false)
        .await?;
    Ok(())
}

#[path = "desk/follow.rs"]
mod follow;
