use super::*;
async fn dispatch(ctx: &Context<'_>, name: &str, input: Value) -> Result<Value> {
    match super::dispatch(ctx, name, input).await? {
        Reply::Complete(data) => Ok(data),
        Reply::Challenge(_) => anyhow::bail!("missing device signature"),
    }
}
use crate::workbench::catalog::Catalog;
use tempfile::TempDir;

async fn fixture(scope: Scope) -> Result<(TempDir, Store, Grant)> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    sqlx::query("INSERT INTO workspaces(id) VALUES('isolated'),('two')")
        .execute(&db.app)
        .await?;
    sqlx::query("INSERT INTO accounts(workspace,username,canonical,verifier) VALUES('isolated','a','a','test')")
        .execute(&db.auth).await?;
    let grant = fixture_grant(&db, scope, "a").await?;
    Ok((tmp, db, grant))
}

async fn fixture_grant(db: &Store, scope: Scope, secret: &str) -> Result<Grant> {
    let raw = secret.repeat(64);
    let server = "http://127.0.0.1:8888";
    sqlx::query(
        "INSERT INTO mcp_clients(id,origin,redirect,confirmed) VALUES('client',?,'local',1)",
    )
    .bind(server)
    .execute(&db.auth)
    .await?;
    sqlx::query("INSERT INTO mcp_grants(id,client,home,workspace,scope,access_key,refresh_key,expires) VALUES('device','client','isolated','isolated',?,?,'refresh',unixepoch()+900)")
        .bind(if scope==Scope::Read{"read"}else{"research"}).bind(crate::accounts::digest(&raw)).execute(&db.auth).await?;
    if scope == Scope::Confirm {
        sqlx::query("INSERT INTO mcp_live_keys VALUES('device',zeroblob(32))")
            .execute(&db.auth)
            .await?;
    }
    let verified = remote::identify(db, server, &raw).await?.unwrap();
    Ok(verified.into_grant())
}

fn batch() -> Value {
    json!({"revision":0,"source":"sample","start":"2026-01-01","end":"2026-01-02",
    "variants":[{"strategy_id":"D2-1"},{"strategy_id":"D2-1","changes":{"/rules/leverage":2}}]})
}

#[test]
fn public_contract_is_closed_and_has_no_secrets() {
    let mut names = std::collections::HashSet::new();
    for t in TOOLS.iter() {
        assert!(names.insert(&t.name));
        assert_eq!(t.input_schema["additionalProperties"], false);
        assert!(t.annotations.is_some());
        let schema = serde_json::to_string(&t.input_schema).unwrap();
        for name in [
            "password",
            "cookie",
            "credential",
            "confirmation",
            "api_key",
            "workspace",
            "token",
            "approve",
        ] {
            assert!(
                !schema.contains(&format!("\"{name}\"")),
                "{} accepts {name}",
                t.name
            );
        }
    }
    assert!(parse::<Empty>(json!({"workspace":"two"})).is_err());
}

#[tokio::test]
async fn access_and_permission_cannot_be_claimed_in_arguments() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Read).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    assert_eq!(
        dispatch(&ctx, "strategy_list", json!({})).await?["total"],
        16
    );
    assert!(dispatch(&ctx, "backtest_submit", batch()).await.is_err());
    assert!(
        dispatch(
            &ctx,
            "strategy_delete",
            json!({"revision":0,"strategy_ids":["D2-1"]})
        )
        .await
        .is_err()
    );
    assert_eq!(Catalog::load(&db, ctx.access(), None).await?.revision, 0);
    assert!(
        dispatch(&ctx, "strategy_list", json!({"workspace":"two"}))
            .await
            .is_err()
    );
    assert!(dispatch(&ctx, "sql", json!({})).await.is_err());
    assert!(db.jobs(ctx.access()).await?.is_empty());
    let denied: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_log WHERE status='denied'")
        .fetch_one(&db.auth)
        .await?;
    assert_eq!(denied, 2);
    let logged: String = sqlx::query_scalar(
        "SELECT subject FROM ai_log WHERE status='denied' AND action='strategy_delete'",
    )
    .fetch_one(&db.auth)
    .await?;
    assert_eq!(logged.rsplit(" · ").next(), Some("D2-1"));
    sqlx::query("DELETE FROM mcp_grants")
        .execute(&db.auth)
        .await?;
    assert!(
        dispatch(&ctx, "strategy_get", json!({"strategy_id":"D2-1"}))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn bitget_margin_can_be_configured_on_legacy_profiles_without_starting_a_task() -> Result<()>
{
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let read = json!({"strategy_id":"A3-1","path":"/bitget_margin_mode"});
    assert_eq!(
        dispatch(&ctx, "strategy_get", read.clone()).await?["profile"],
        "isolated"
    );
    let q = json!({"strategy_id":"A3-1","revision":0,"target_id":"A3-1","replace":true,"changes":{"/bitget_margin_mode":"crossed"}});
    let mut bad = q.clone();
    bad["changes"]["/bitget_margin_mode"] = json!("incorrect");
    assert!(dispatch(&ctx, "strategy_save", bad).await.is_err());
    let saved = dispatch(&ctx, "strategy_save", q).await?;
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        dispatch(&ctx, "strategy_get", read).await?["profile"],
        "crossed"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT (SELECT count(*) FROM desk_tasks)+(SELECT count(*) FROM desk_dispatch)"
        )
        .fetch_one(&db.app)
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn strict_daily_never_falls_back_to_another_source_or_follow() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let base = json!({"revision":0,"exchange":"binance","source":"public","require_daily":true,
        "start":"2026-01-01","end":"2026-01-02","sample_seconds":60,"variants":[{"strategy_id":"D2-1"}]});
    for (field, bad) in [
        ("follow", json!(true)),
        ("source", json!("sample")),
        ("sample_seconds", json!(30)),
        ("exchange", json!("gate")),
        ("signal_source", json!("binance")),
        ("aggregate_exchanges", json!(["gate"])),
        ("all_history", json!(true)),
    ] {
        let mut q = base.clone();
        q[field] = bad;
        assert!(dispatch(&ctx, "backtest_submit", q).await.is_err());
    }
    assert!(db.jobs(ctx.access()).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn market_group_round_trips_without_starting_a_worker() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut query = batch();
    query["aggregate_exchanges"] = json!(["binance", "gate", "binance"]);
    assert!(
        dispatch(&ctx, "backtest_submit", query.clone())
            .await
            .is_err()
    );
    query["source"] = json!("public");
    query["exchange"] = json!("gate");
    let a = dispatch(&ctx, "backtest_submit", query.clone()).await?;
    let job = &a["jobs"][0];
    assert_eq!(job["aggregate_exchanges"], json!(["binance"]));
    let id = &job["job_id"];
    let detail = dispatch(
        &ctx,
        "backtest_detail",
        json!({"job_id":id,"section":"profile"}),
    )
    .await?;
    assert_eq!(detail["aggregate_exchanges"], job["aggregate_exchanges"]);
    query["aggregate_exchanges"] = json!([]);
    let b = dispatch(&ctx, "backtest_submit", query).await?;
    let other = &b["jobs"][0]["job_id"];
    assert_ne!(id, other);
    let comparison = dispatch(&ctx, "backtest_results", json!({"job_ids":[id,other]})).await?;
    assert_eq!(comparison["same_market_and_window"], false);
    Ok(())
}

#[tokio::test]
async fn saved_interest_group_is_per_strategy_and_unset_is_different_from_empty() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut c = Catalog::load(&db, ctx.access(), None).await?;
    let source = "qxs 1\nstrategy OI-SET \"OI\"\nsymbol ETH_USDT\nperiod 15m\nuse oi_qty\nlong = oi_qty > 0\nsize = 25\n";
    let mut p =
        crate::strategy::script::compile(source, &c.indicator_catalog, &Default::default())?
            .profile;
    p["aggregate_exchanges"] = json!(["gate", "binance"]);
    c.put(p, true)?;
    c.commit(&db, ctx.access(), 0, "OI-SET".into())
        .await?
        .unwrap();
    let mut query = batch();
    query["revision"] = json!(1);
    query["source"] = json!("public");
    query["exchange"] = json!("gate");
    query["variants"] = json!([{"strategy_id":"OI-SET"},{"strategy_id":"D2-1"}]);
    let inherited = dispatch(&ctx, "backtest_submit", query.clone()).await?;
    let first = &inherited["jobs"][0];
    assert_eq!(first["aggregate_exchanges"], json!(["binance"]));
    assert_eq!(inherited["jobs"][1]["aggregate_exchanges"], json!([]));
    query["aggregate_exchanges"] = json!([]);
    let one = dispatch(&ctx, "backtest_submit", query).await?;
    assert_eq!(one["jobs"][0]["aggregate_exchanges"], json!([]));
    assert_ne!(first["job_id"], one["jobs"][0]["job_id"]);
    let mut change = json!({"revision":1,"strategy_id":"OI-SET","target_id":"OI-SET","replace":true,
        "changes":{"/aggregate_exchanges":["bad"]}});
    assert!(
        dispatch(&ctx, "strategy_save", change.clone())
            .await
            .is_err()
    );
    change["changes"]["/aggregate_exchanges"] = json!([]);
    let saved = dispatch(&ctx, "strategy_save", change).await?;
    assert_eq!(saved["revision"], 2);
    let read = dispatch(
        &ctx,
        "strategy_get",
        json!({"strategy_id":"OI-SET","path":"/aggregate_exchanges"}),
    )
    .await?;
    assert_eq!(read["profile"], json!([]));
    let old = dispatch(
        &ctx,
        "backtest_detail",
        json!({"job_id":first["job_id"],"section":"profile"}),
    )
    .await?;
    assert_eq!(old["aggregate_exchanges"], json!(["binance"]));
    let policy = json!({
        "price":{"mode":"custom","exchanges":["okx","binance"]},
        "volume":{"mode":"account"},
        "open_interest":{"mode":"custom","exchanges":["binance"]}
    });
    let save = json!({"revision":2,"strategy_id":"OI-SET","target_id":"OI-SET","replace":true,
        "changes":{"/data_sources":policy,"/backfill_exchanges":["bitget","okx","binance"]}});
    let mut invalid = save.clone();
    invalid["changes"]["/backfill_exchanges"] = json!(["gate", "gate"]);
    assert!(dispatch(&ctx, "strategy_save", invalid).await.is_err());
    let mut bad = save.clone();
    bad["changes"]["/data_sources"]["open_interest"]["exchanges"] = json!([]);
    assert!(dispatch(&ctx, "strategy_save", bad).await.is_err());
    let saved = dispatch(&ctx, "strategy_save", save).await?;
    assert_eq!(saved["revision"], 3);
    let read = dispatch(
        &ctx,
        "strategy_get",
        json!({"strategy_id":"OI-SET","path":"/data_sources"}),
    )
    .await?;
    assert_eq!(read["profile"], policy);
    let mut request = batch();
    request["revision"] = json!(3);
    request["source"] = json!("public");
    request["sample_seconds"] = json!(60);
    request["exchange"] = json!("gate");
    request["runtime"] = json!({"evaluation":"close","matching":"bars"});
    request["variants"] = json!([{"strategy_id":"OI-SET"}]);
    let fresh = dispatch(&ctx, "backtest_submit", request.clone()).await?;
    let spec = &fresh["jobs"][0];
    assert_eq!(spec["data_sources"], policy);
    assert_eq!(
        spec["backfill_exchanges"],
        json!(["bitget", "okx", "binance"])
    );
    let order = dispatch(
        &ctx,
        "strategy_get",
        json!({"strategy_id":"OI-SET","path":"/backfill_exchanges"}),
    )
    .await?;
    assert_eq!(order["profile"], spec["backfill_exchanges"]);
    let mut reordered = request.clone();
    reordered["variants"][0]["changes"] = json!({"/backfill_exchanges":["okx","bitget","binance"]});
    let second = dispatch(&ctx, "backtest_submit", reordered).await?;
    assert_ne!(second["jobs"][0]["job_id"], spec["job_id"]);
    assert_eq!(
        second["jobs"][0]["resolved_sources"],
        spec["resolved_sources"]
    );
    assert_eq!(
        spec["resolved_sources"],
        json!({"price":["okx","binance"],"volume":["gate"],"open_interest":["binance"]})
    );
    let detail = dispatch(
        &ctx,
        "backtest_detail",
        json!({"job_id":spec["job_id"],"section":"profile"}),
    )
    .await?;
    assert_eq!(detail["resolved_sources"], spec["resolved_sources"]);
    assert_ne!(first["job_id"], spec["job_id"]);
    request["data_sources"] =
        json!({"open_interest":{"mode":"custom","exchanges":["okx","bitget"]}});
    let one_off = dispatch(&ctx, "backtest_submit", request.clone()).await?;
    assert_eq!(
        one_off["jobs"][0]["resolved_sources"],
        json!({"price":["gate"],"volume":["gate"],"open_interest":["bitget","okx"]})
    );
    request["aggregate_exchanges"] = json!(["gate"]);
    assert!(dispatch(&ctx, "backtest_submit", request).await.is_err());
    let read = dispatch(
        &ctx,
        "strategy_get",
        json!({"strategy_id":"OI-SET","path":"/data_sources"}),
    )
    .await?;
    assert_eq!(read["profile"], policy);
    Ok(())
}

#[tokio::test]
async fn batch_strategy_deletion_is_atomic_recoverable_and_keeps_the_default() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let before = Catalog::load(&db, ctx.access(), None).await?;
    for (revision, id) in ["COPY-ONE", "COPY-TWO"].iter().enumerate() {
        let input = json!({"strategy_id":"D2-1","target_id":id,"revision":revision});
        dispatch(&ctx, "strategy_save", input).await?;
    }
    let del = json!({"revision":2,"strategy_ids":["COPY-ONE","COPY-TWO"]});
    assert_eq!(subject(&del), "COPY-ONE · COPY-TWO");
    for ids in [
        json!([]),
        json!(["COPY-ONE", "COPY-ONE"]),
        json!(["COPY-ONE", "missing"]),
        json!(["COPY-ONE", "baseline"]),
        json!(["COPY-ONE", before.active["id"]]),
        json!(["COPY-*"]),
        json!(vec!["COPY-ONE"; 33]),
    ] {
        assert!(
            dispatch(
                &ctx,
                "strategy_delete",
                json!({"revision":2,"strategy_ids":ids})
            )
            .await
            .is_err()
        );
    }
    let mut stale = del.clone();
    stale["revision"] = json!(1);
    assert!(dispatch(&ctx, "strategy_delete", stale).await.is_err());
    sqlx::raw_sql(
        "INSERT INTO desk_accounts(id,workspace,exchange,environment,label)
       VALUES('a','isolated','gate','paper','Test');
       INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
       VALUES ('d','isolated','a',2,'{}',json_object('profile_id','COPY-TWO'));
       INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow)
       VALUES('t','d','isolated','a','ETH_USDT','running',1);",
    )
    .execute(&db.app)
    .await?;
    assert!(
        dispatch(&ctx, "strategy_delete", del.clone())
            .await
            .is_err()
    );
    let current = Catalog::load(&db, ctx.access(), None).await?;
    assert_eq!(current.revision, 2);
    assert!(current.find("COPY-ONE").is_some() && current.find("COPY-TWO").is_some());
    sqlx::query("UPDATE desk_tasks SET state='stopped' WHERE id='t'")
        .execute(&db.app)
        .await?;
    let result = dispatch(&ctx, "strategy_delete", del.clone()).await?;
    assert_eq!(result["source_revision"], 2);
    assert_eq!(result["revision"], 3);
    assert_eq!(result["active"], before.active["id"]);
    assert_eq!(result["deleted"].as_array().unwrap().len(), 2);
    assert!(dispatch(&ctx, "strategy_delete", del).await.is_err());
    let after = Catalog::load(&db, ctx.access(), None).await?;
    assert!(after.find("COPY-ONE").is_none() && after.find("COPY-TWO").is_none());
    assert_eq!(after.active, before.active);
    let restore =
        json!({"strategy_id":"COPY-ONE","target_id":"COPY-ONE","revision":3,"source_revision":2});
    dispatch(&ctx, "strategy_save", restore).await?;
    let restored = Catalog::load(&db, ctx.access(), None).await?;
    assert_eq!(restored.find("COPY-ONE"), current.find("COPY-ONE"));
    assert!(restored.find("COPY-TWO").is_none());
    Ok(())
}

#[tokio::test]
async fn edits_use_existing_fields_and_preserve_active_snapshot() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let c = Catalog::load(&db, ctx.access(), None).await?;
    let mut q = json!({"strategy_id":"D2-1","target_id":"D2-EX","revision":0,"name":"临时配置",
        "changes":{"/rules/risk/giveback":"42"}});
    let dry = dispatch(&ctx, "strategy_check", q.clone()).await?;
    assert_eq!(dry["saved"], false);
    assert_eq!(Catalog::load(&db, ctx.access(), None).await?.revision, 0);
    for path in [
        "/id",
        "/name",
        "/rules/not_a_field",
        "/rules/risk/stop_long/../../",
        "/rules/format",
    ] {
        let mut bad = q.clone();
        bad["changes"] = json!({(path):"abc"});
        assert!(dispatch(&ctx, "strategy_save", bad).await.is_err());
    }
    let saved = dispatch(&ctx, "strategy_save", q.clone()).await?;
    assert_eq!(saved["revision"], 1);
    assert_eq!(dry["fingerprint"], saved["fingerprint"]);
    assert!(dispatch(&ctx, "strategy_save", q.clone()).await.is_err());
    q["revision"] = json!(1);
    q["changes"]["/rules/risk/giveback"] = json!("45");
    assert!(dispatch(&ctx, "strategy_save", q).await.is_err());
    let now = Catalog::load(&db, ctx.access(), None).await?;
    assert_eq!(now.find("D2-1"), c.find("D2-1"));
    assert_eq!(now.active, c.active);
    assert_eq!(
        now.find("D2-EX").unwrap()["rules"]["risk"]["giveback"],
        "42"
    );
    assert_eq!(now.revision, 1);
    Ok(())
}

#[tokio::test]
async fn report_metadata_preserves_estimates_and_separates_clocks() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut query = batch();
    query["sample_seconds"] = json!(5);
    query["runtime"] = json!({"evaluation":"20ms","matching":"trades"});
    let a = dispatch(&ctx, "backtest_submit", query.clone()).await?;
    let job = &a["jobs"][0];
    assert_eq!(job["sample_seconds"], 10);
    assert_eq!(job["playback"]["estimated"], true);
    assert_eq!(job["playback"]["requested_seconds"], 5);
    assert_eq!(job["playback"]["covered_windows"], 0);
    let id = &job["job_id"];
    let detail = dispatch(
        &ctx,
        "backtest_detail",
        json!({"job_id":id,"section":"profile"}),
    )
    .await?;
    assert_eq!(detail["runtime"], query["runtime"]);
    assert_eq!(detail["playback"], job["playback"]);
    query["runtime"]["evaluation"] = json!("trade");
    let b = dispatch(&ctx, "backtest_submit", query.clone()).await?;
    let other = &b["jobs"][0]["job_id"];
    assert_ne!(id, other);
    let both = dispatch(&ctx, "backtest_results", json!({"job_ids":[id,other]})).await?;
    assert_eq!(both["same_market_and_window"], true);
    assert_eq!(both["same_playback"], false);
    assert_eq!(both["jobs"][0]["playback"], job["playback"]);
    query["signal_source"] = json!("okx");
    query["trade_archive"] = json!("Synthetic");
    assert!(dispatch(&ctx, "backtest_submit", query).await.is_err());
    Ok(())
}

#[tokio::test]
async fn reservation_is_atomic_reused_and_isolated() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut invalid = batch();
    invalid["variants"][1]["changes"]["/rules/leverage"] = json!(0);
    assert!(dispatch(&ctx, "backtest_submit", invalid).await.is_err());
    assert!(db.jobs(ctx.access()).await?.is_empty());
    sqlx::query("WITH RECURSIVE x(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM x WHERE n<31)
        INSERT INTO jobs(id,workspace,name,snapshot_sha256,status,total) SELECT 'j'||n,'isolated','seed','fixture','queued',10 FROM x")
        .execute(&db.app).await?;
    assert!(dispatch(&ctx, "backtest_submit", batch()).await.is_err());
    assert_eq!(db.jobs(ctx.access()).await?.len(), 31);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM desk_runs")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(n, 0);
    sqlx::query("DELETE FROM jobs WHERE name='seed'")
        .execute(&db.app)
        .await?;
    let results = dispatch(&ctx, "backtest_submit", batch()).await?;
    let id = results["jobs"][0]["job_id"].as_str().unwrap();
    let other = results["jobs"][1]["job_id"].as_str().unwrap();
    assert_ne!(id, other);
    let again = dispatch(&ctx, "backtest_submit", batch()).await?;
    assert_eq!(again["jobs"][0]["job_id"], id);
    assert_eq!(again["jobs"][1]["created"], false);
    let view = dispatch(&ctx, "backtest_results", json!({"job_ids":[other,id]})).await?;
    assert_eq!(view["jobs"][0]["job_id"], other);
    assert_eq!(view["same_market_and_window"], true);
    assert!(
        dispatch(&ctx, "backtest_cancel", json!({"job_id":other})).await?["cancelled"]
            .as_bool()
            .unwrap()
    );
    sqlx::query("UPDATE desk_runs SET hidden=1 WHERE job_id=?")
        .bind(id)
        .execute(&db.app)
        .await?;
    assert!(
        dispatch(&ctx, "backtest_results", json!({"job_ids":[id]}))
            .await
            .is_err()
    );
    assert!(
        dispatch(
            &ctx,
            "backtest_detail",
            json!({"job_id":id,"section":"profile"})
        )
        .await
        .is_err()
    );
    assert!(
        dispatch(&ctx, "backtest_cancel", json!({"job_id":id}))
            .await
            .is_err()
    );
    let (_, _, mut foreign) = fixture(Scope::Research).await?;
    foreign.access.workspace = "two".into();
    assert!(
        research::run(
            &Context {
                db: &db,
                grant: &foreign,
                request: None
            },
            other
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn unattended_live_and_forged_approvals_are_rejected() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Confirm).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut q = json!({"strategy_id":"A3-1","revision":0,"symbol":"ETH_USDT","sample_seconds":60,"source":"public",
        "targets":[{"account_id":"fake","revision":1,"initial_usdt":100,"leverage":2,"max_notional_usdt":150}]});
    let e = dispatch(&ctx, "live_start", q.clone()).await.unwrap_err();
    assert!(e.to_string().contains("插件"));
    q["approve"] = json!(true);
    assert!(
        dispatch(&ctx, "live_start", q)
            .await
            .unwrap_err()
            .to_string()
            .contains("参数")
    );
    let n:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM desk_tasks)+(SELECT count(*) FROM desk_live_reviews)+(SELECT count(*) FROM desk_direct)").fetch_one(&db.app).await?;
    assert_eq!(n, 0);
    Ok(())
}

#[tokio::test]
async fn plugin_grants_are_excluded_from_backups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(&dir.path().join("data")).await?;
    let path = dir.path().join("copy");
    crate::storage::backup::snapshot(&db.root, &path, true).await?;
    let copy =
        crate::storage::database::connect(&path.join("data/auth/accounts.sqlite3"), 1).await?;
    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('ai_device','ai_clients','ai_requests','ai_log','mcp_clients','mcp_grants','mcp_rotated')",
    )
    .fetch_one(&copy)
    .await?;
    assert_eq!(found, 0);
    copy.close().await;
    Ok(())
}

#[tokio::test]
async fn upgrade_never_reuses_a_shared_grant() -> Result<()> {
    let (tmp, db, grant) = fixture(Scope::Confirm).await?;
    sqlx::raw_sql(
        "CREATE TABLE ai_device(id TEXT PRIMARY KEY);INSERT INTO ai_device VALUES('deprecated');
        CREATE TABLE ai_clients(id TEXT PRIMARY KEY);INSERT INTO ai_clients VALUES('old');
        CREATE TABLE ai_requests(ticket TEXT);INSERT INTO ai_requests VALUES('pending');",
    )
    .execute(&db.auth)
    .await?;
    let new = Store::open(tmp.path()).await?;
    let count:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM ai_device)+(SELECT count(*) FROM ai_clients)+(SELECT count(*) FROM ai_requests)").fetch_one(&new.auth).await?;
    assert_eq!(count, 0);
    grant.current(&new).await?;
    Ok(())
}

#[test]
fn remote_tool_table_separates_private_local_and_shared_operations() {
    let mut discovered = 0;
    for t in TOOLS.iter() {
        let (need, audience) = policy(&t.name).unwrap();
        if audience == Audience::Shared {
            assert_eq!(need, Scope::Read);
        }
        let live = matches!(t.name.as_ref(), "live_start" | "live_stop");
        assert_eq!(need == Scope::Confirm, live);
        if live {
            assert!(audience == Audience::Owner);
            assert!(!Scope::Read.permits(need) && !Scope::Research.permits(need));
            assert!(t.annotations.as_ref().unwrap().destructive_hint == Some(true));
        }
        if t.name == "strategy_delete" {
            assert!(audience == Audience::Owner && need == Scope::Research);
            assert_eq!(t.annotations.as_ref().unwrap().destructive_hint, Some(true));
            assert!(!Scope::Read.permits(need));
        }
        if t.name.starts_with("demo_") {
            assert!(audience == Audience::Local);
        }
        if audience != Audience::Local && Scope::Research.permits(need) {
            discovered += 1;
        }
    }
    assert_eq!(discovered, 21);
    assert!(policy("execution_status").unwrap().1 == Audience::Owner);
}

#[tokio::test]
async fn restored_backtest_summaries_keep_metrics_without_reusing_archived_runs() -> Result<()> {
    use crate::storage::backup;
    let (tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let mut request = batch();
    request["variants"].as_array_mut().unwrap().truncate(1);
    let original = dispatch(&ctx, "backtest_submit", request.clone()).await?;
    let id = original["jobs"][0]["job_id"].as_str().unwrap();
    assert!(crate::jobs::once(&db).await?);
    let before = dispatch(&ctx, "backtest_results", json!({"job_ids":[id]})).await?;
    assert_eq!(before["completed"], 1);
    let folder = tempfile::tempdir()?;
    let copy = folder.path().join("snapshot");
    let restore = folder.path().join("isolated");
    backup::summary_snapshot(tmp.path(), &copy, true).await?;
    backup::restore(&copy, &restore).await?;
    let recovered = Store::open(&restore).await?;
    let invalid = Context {
        db: &recovered,
        grant: &g,
        request: None,
    };
    assert!(
        dispatch(&invalid, "backtest_results", json!({"job_ids":[id]}))
            .await
            .is_err()
    );
    let fresh = fixture_grant(&recovered, Scope::Research, "b").await?;
    let context = Context {
        db: &recovered,
        grant: &fresh,
        request: None,
    };
    let after = dispatch(&context, "backtest_results", json!({"job_ids":[id]})).await?;
    assert_eq!(after["jobs"][0]["summary_only"], true);
    assert_eq!(after["jobs"][0]["metrics"], before["jobs"][0]["metrics"]);
    let inspect = |s: &str| json!({"job_id":id,"section":s});
    let result = dispatch(&context, "backtest_detail", inspect("summary")).await?;
    assert_eq!(result["summary_only"], true);
    assert_eq!(
        result["return_pct"],
        after["jobs"][0]["metrics"]["return_pct"]
    );
    assert_eq!(
        dispatch(&context, "backtest_detail", inspect("profile")).await?,
        dispatch(&ctx, "backtest_detail", inspect("profile")).await?
    );
    for s in ["fills", "daily", "signals"] {
        let err = dispatch(&context, "backtest_detail", inspect(s))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("重新回测"));
    }
    let next = dispatch(&context, "backtest_submit", request).await?;
    assert_ne!(next["jobs"][0]["job_id"], id);
    assert_eq!(next["jobs"][0]["created"], true);
    Ok(())
}

#[tokio::test]
async fn execution_status_filters_gate_rejections_and_never_exposes_raw_responses() -> Result<()> {
    let (_tmp, db, grant) = fixture(Scope::Read).await?;
    let ctx = Context {
        db: &db,
        grant: &grant,
        request: None,
    };
    sqlx::raw_sql("INSERT INTO desk_accounts(id,workspace,exchange,environment,label)
        VALUES('a','isolated','gate','demo','fixture');
        INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
        VALUES('source','isolated','a',1,'{}',json_object('profile_id','HS-TEST'));
        INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote,error)
        VALUES('task','source','isolated','a','ETH_USDT','failed',1,1,
        '交易所设置未核对通过。Gate 模拟盘 · 设置合约杠杆（HTTP 400 · LEVERAGE_TOO_HIGH）account-private-text');")
        .execute(&db.app).await?;
    let view = dispatch(&ctx, "execution_status", json!({})).await?;
    let failed = &view["tasks"][0];
    assert_eq!(failed["diagnostic"]["code"], "leverage_setting");
    assert_eq!(
        failed["diagnostic"]["gate"],
        json!({"operation":"leverage","http_status":400,"label":"LEVERAGE_TOO_HIGH"})
    );
    assert!(failed["settings_review"].is_null());
    assert!(!view.to_string().contains("account-private-text"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_dispatch")
            .fetch_one(&db.app)
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn qxs_compiles_checks_submits_and_recalls_without_rewriting_the_base() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let code = r#"qxs 1
strategy MCP-QXS "代码试算"
symbol ETH_USDT
period 5m
input float stake = 3 range 1 8
set leverage = 2
long = price > 0
size_principal = IF(side > 0, stake, stake / 2)
"#;
    let args = json!({"revision":0,"strategy_id":"MCP-QXS","source":code,"parameters":{"stake":6}});
    let result = dispatch(&ctx, "strategy_check", args.clone()).await?;
    assert_eq!(result["sizing"]["method"], "principal");
    assert_eq!(result["compiled"]["inputs"][0]["value"], 6);
    assert_eq!(result["saved"], false);
    let read = json!({"strategy_id":"MCP-QXS","as_source":true});
    assert!(dispatch(&ctx, "strategy_get", read.clone()).await.is_err());
    for (field, value) in [
        ("changes", json!({"/rules/leverage":3})),
        ("source_revision", json!(0)),
        ("strategy_id", json!("OTH")),
        ("parameters", json!({"stake":99})),
        ("expected_fingerprint", json!("mismatch")),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        assert!(
            dispatch(&ctx, "strategy_check", bad).await.is_err(),
            "{field}"
        );
    }
    let mut q = batch();
    q["variants"] = json!([{"strategy_id":"MCP-QXS","source":code,"parameters":{"stake":6},"expected_fingerprint":result["fingerprint"]},
        {"strategy_id":"MCP-QXS","source":code,"parameters":{"stake":2}}]);
    let mut bad = q.clone();
    bad["variants"][1]["parameters"]["stake"] = json!(10);
    assert!(dispatch(&ctx, "backtest_submit", bad).await.is_err());
    assert!(db.jobs(ctx.access()).await?.is_empty());
    let jobs = dispatch(&ctx, "backtest_submit", q).await?;
    assert_ne!(jobs["jobs"][0]["job_id"], jobs["jobs"][1]["job_id"]);
    let job = &jobs["jobs"][0];
    assert_eq!(job["fingerprint"], result["fingerprint"]);
    let from_job = json!({"strategy_id":"MCP-QXS","as_source":true,"source_job_id":job["job_id"]});
    let frozen = dispatch(&ctx, "strategy_get", from_job.clone()).await?;
    assert_eq!(frozen["fingerprint"], result["fingerprint"]);
    assert_eq!(frozen["inputs"][0]["default"], 6);
    let restored = dispatch(
        &ctx,
        "strategy_check",
        json!({"revision":0,"strategy_id":"MCP-QXS",
        "source_job_id":job["job_id"],"expected_fingerprint":result["fingerprint"]}),
    )
    .await?;
    assert_eq!(restored["fingerprint"], result["fingerprint"]);
    let mut mismatch = from_job;
    mismatch["strategy_id"] = json!("OTHER");
    assert!(dispatch(&ctx, "strategy_get", mismatch).await.is_err());
    assert!(dispatch(&ctx, "strategy_get", read.clone()).await.is_err());
    let mut save = args.clone();
    save["target_id"] = json!("MCP-QXS");
    save["expected_fingerprint"] = result["fingerprint"].clone();
    let saved = dispatch(&ctx, "strategy_save", save.clone()).await?;
    assert_eq!(saved["revision"], 1);
    assert_eq!(saved["fingerprint"], result["fingerprint"]);
    assert!(dispatch(&ctx, "strategy_save", save).await.is_err());
    let source = dispatch(&ctx, "strategy_get", read.clone()).await?;
    assert!(
        source["source"]
            .as_str()
            .unwrap()
            .contains("stake = 6 range")
    );
    assert!(source["next_offset"].is_null());
    let adjust = json!({"revision":1,"strategy_id":"MCP-QXS","target_id":"MCP-QXS","replace":true,"parameters":{"stake":5}});
    let updated = dispatch(&ctx, "strategy_save", adjust).await?;
    assert_eq!(updated["revision"], 2);
    let mut historic = read.clone();
    historic["revision"] = json!(1);
    assert_eq!(
        dispatch(&ctx, "strategy_get", historic).await?["source"],
        source["source"]
    );
    assert_eq!(
        dispatch(&ctx, "strategy_get", read).await?["inputs"][0]["default"],
        5
    );
    Ok(())
}

#[tokio::test]
async fn qxs_source_pagination_is_pinned_and_unicode_safe() -> Result<()> {
    let (_tmp, db, g) = fixture(Scope::Research).await?;
    let ctx = Context {
        db: &db,
        grant: &g,
        request: None,
    };
    let code = format!(
        "qxs 1\nstrategy SOURCE \"源\"\nsymbol ETH_USDT\nperiod 5m\nlong = 1\n# {}\n",
        "源码测试".repeat(3600)
    );
    dispatch(
        &ctx,
        "strategy_save",
        json!({"revision":0,"strategy_id":"SOURCE","target_id":"SOURCE","source":code}),
    )
    .await?;
    let mut query = json!({"strategy_id":"SOURCE","as_source":true});
    let a = dispatch(&ctx, "strategy_get", query.clone()).await?;
    assert_eq!(a["next_offset"], 12000);
    query["source_offset"] = a["next_offset"].clone();
    assert!(dispatch(&ctx, "strategy_get", query.clone()).await.is_err());
    query["revision"] = a["revision"].clone();
    let b = dispatch(&ctx, "strategy_get", query).await?;
    assert_eq!(a["source_fingerprint"], b["source_fingerprint"]);
    assert_eq!(
        format!(
            "{}{}",
            a["source"].as_str().unwrap(),
            b["source"].as_str().unwrap()
        ),
        code
    );
    Ok(())
}
