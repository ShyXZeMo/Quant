//! No exchange keys or worker. A heartbeat fixture allows us to exercise the
//! same browser requests and SQLite admission transaction as a real launch.
use super::{Router, Store, Value, account, api, call, json, post, read};
use anyhow::Result;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;

async fn submit(app: &Router, who: &str, route: &str, data: &Value, success: bool) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/desk/runner/{route}"))
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-quantxzemo", "1")
        .header("content-type", "application/json")
        .header("cookie", who)
        .body(Body::from(data.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 32768).await.unwrap()).unwrap();
    assert_eq!(status.is_success(), success, "{route} {status} {body}");
    assert!(!status.is_server_error(), "{body}");
    body
}

#[tokio::test]
async fn only_the_owner_can_confirm_one_exact_live_batch_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db.clone(), dir.path().join("web"));
    let (owner, workspace) = account(&app, "ready-owner").await;
    let (other, _) = account(&app, "only-reader").await;
    let (second_session, _) = super::super::user_session(&app, "ready-owner", "login").await;
    assert_eq!(
        call(
            &app,
            &owner,
            "POST",
            "/api/auth/shares",
            json!({"username":"only-reader"})
        )
        .await
        .0,
        204
    );
    assert_eq!(
        call(
            &app,
            &other,
            "POST",
            "/api/auth/spaces",
            json!({"workspace":workspace})
        )
        .await
        .0,
        204
    );
    let cfg = json!({"strategy_id":"D2-1","revision":read(&app,&owner,"profiles").await["revision"],"symbol":"ETH_USDT","sample_seconds":60,"source":"public"});
    let mut targets = vec![];
    // Binance has no public, account-independent ceiling. Keep the admission
    // test fully offline. Public contract bounds use fixtures in contracts::limits.
    for id in ["alpha", "beta"] {
        sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,snapshot)
            VALUES(?,?,'binance','live',?,?,json_object('checked_at',unixepoch(),'available',9000,'mode','dual','positions',json_array()))")
            .bind(id).bind(&workspace).bind(id).bind(id).execute(&db.app).await?;
        targets.push(json!({"account_id":id,"revision":1,"initial_usdt":150}));
    }
    let frozen = post(
        &app,
        &owner,
        "runner/prepare",
        json!({"direct":cfg,"targets":targets}),
        true,
    )
    .await;
    let mut requests = vec![];
    for row in frozen.as_array().unwrap() {
        requests.push(json!({"account_id":row["account_id"],"revision":1,"job_id":row["job_id"],"follow":true}));
    }
    let review = json!({"targets":requests});
    submit(&app, &owner, "review", &review, false).await; // Offline
    sqlx::query("INSERT INTO desk_runner VALUES(1,unixepoch(),0)")
        .execute(&db.app)
        .await?;
    submit(&app, &owner, "review", &review, false).await; // Operator lock
    sqlx::query("UPDATE desk_runner SET live=1")
        .execute(&db.app)
        .await?;
    let status = read(&app, &owner, "runners").await;
    assert_eq!(status["owner_confirmation"], true);
    assert_eq!(status["live_enabled"], false);
    assert_eq!(
        read(&app, &other, "runners").await["owner_confirmation"],
        false
    );
    submit(&app, &other, "review", &review, false).await;
    post(&app, &owner, "runner/review", review.clone(), false).await; // Missing secure origin
    let id = submit(&app, &owner, "review", &review, true).await;
    let mut batch = json!({"targets":requests,"review_id":id["review_id"]});
    // The browser submits a one-use review without requiring a typed phrase.
    let mut wrong = batch.clone();
    wrong["targets"][0]["confirmation"] = json!("unrelated");
    submit(&app, &owner, "batch", &wrong, false).await;
    submit(&app, &other, "batch", &batch, false).await;
    submit(&app, &second_session, "batch", &batch, false).await;
    submit(&app, &owner, "start", &batch["targets"][0], false).await;
    let mut part = batch.clone();
    part["targets"].as_array_mut().unwrap().pop();
    submit(&app, &owner, "batch", &part, false).await;
    let mut changed = batch.clone();
    changed["targets"][0]["revision"] = json!(2);
    submit(&app, &owner, "batch", &changed, false).await;
    let mut missing = batch.clone();
    missing.as_object_mut().unwrap().remove("review_id");
    submit(&app, &owner, "batch", &missing, false).await;
    sqlx::query("UPDATE desk_live_reviews SET created=unixepoch()-181 WHERE account_id='beta'")
        .execute(&db.app)
        .await?;
    submit(&app, &owner, "batch", &batch, false).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM desk_live_reviews WHERE task_id IS NOT NULL"
        )
        .fetch_one(&db.app)
        .await?,
        0
    );
    assert_eq!(read(&app, &owner, "runners").await["tasks"], json!([]));
    batch["review_id"] = submit(&app, &owner, "review", &review, true).await["review_id"].clone();
    let started = submit(&app, &owner, "batch", &batch, true).await;
    assert_eq!(started.as_array().unwrap().len(), 2);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM desk_live_reviews r JOIN desk_tasks t ON r.task_id=t.id AND r.generation=t.generation AND r.source_id=t.source_id AND r.account_id=t.account_id WHERE t.remote=1").fetch_one(&db.app).await?,2);
    sqlx::query("UPDATE desk_tasks SET state='stopped',generation=generation+1")
        .execute(&db.app)
        .await?;
    submit(&app, &owner, "batch", &batch, false).await;
    assert_eq!(
        read(&app, &owner, "runners").await["tasks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    Ok(())
}
