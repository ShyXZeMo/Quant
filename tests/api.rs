use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use quantxzemo::{api, jobs, storage::Store};
use serde_json::{Value, json};
use tower::ServiceExt;

#[path = "support/desk.rs"]
mod desk;

async fn call(
    app: &Router,
    token: &str,
    method: &str,
    path: &str,
    data: Value,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", token)
        .header("x-quant-tape", "sample")
        .header("x-quantxzemo", "1")
        .header("content-type", "application/json")
        .body(Body::from(data.to_string()))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn account(app: &Router, name: &str) -> (String, String) {
    user_session(app, name, "register").await
}

async fn user_session(app: &Router, name: &str, action: &str) -> (String, String) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/auth/{action}"))
        .header("content-type", "application/json")
        .header("x-quantxzemo", "1")
        .body(Body::from(
            json!({"username":name,"password":"test-only-密码"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    let cookie = res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let user: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 2048).await.unwrap()).unwrap();
    (cookie, user["workspace"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn job_pages_keep_equal_timestamps_and_private_cursors_isolated() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let app = api::router(db.clone(), dir.path().join("web"));
    let (first, a) = account(&app, "first").await;
    let (second, b) = account(&app, "second").await;
    // A batch can be committed with the same server timestamp for all rows.
    sqlx::query(
        "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<103)
         INSERT INTO jobs(id,workspace,name,status,created,total,snapshot_sha256)
         SELECT printf('id-%03d',n),?,'demo','cancelled',1704067200,9,'' FROM seq",
    )
    .bind(a)
    .execute(&db.app)
    .await?;
    sqlx::query(
        "INSERT INTO jobs(id,workspace,name,status,created,total,snapshot_sha256)
         VALUES('other',?,'demo','cancelled',1704067200,9,'')",
    )
    .bind(b)
    .execute(&db.app)
    .await?;
    let (_, head) = call(&app, &first, "GET", "/api/jobs", Value::Null).await;
    assert_eq!(head.as_array().unwrap().len(), 100);
    assert_eq!(head[99]["id"], "id-004");
    let next = "/api/jobs?before=id-004";
    let (_, tail) = call(&app, &first, "GET", next, Value::Null).await;
    assert_eq!(tail.as_array().unwrap().len(), 3);
    assert_eq!(tail[2]["id"], "id-001");
    assert_eq!(
        call(&app, &second, "GET", next, Value::Null).await.1,
        json!([])
    );
    assert_eq!(
        call(&app, &first, "GET", "/api/jobs?before=other", Value::Null)
            .await
            .1,
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn http_tests_for_identity_submission_report_and_download() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let router = api::router(db.clone(), dir.path().join("nonexistent-web"));
    let (editor, owner) = account(&router, "owner").await;
    let (viewer, _) = account(&router, "viewer").await;
    let (other, _) = account(&router, "other").await;
    assert_eq!(
        call(
            &router,
            &editor,
            "POST",
            "/api/auth/shares",
            json!({"username":"viewer"})
        )
        .await
        .0,
        204
    );
    assert_eq!(
        call(
            &router,
            &viewer,
            "POST",
            "/api/auth/spaces",
            json!({"workspace":owner})
        )
        .await
        .0,
        204
    );
    let get = |k: &str, path: &str| {
        let (key, p, r) = (k.to_string(), path.to_string(), router.clone());
        async move { call(&r, &key, "GET", &p, Value::Null).await }
    };
    assert_eq!(get("bad", "/api/me").await.0, 401);
    assert_eq!(get(&viewer, "/api/me").await.1["role"], "viewer");
    let (status, examples) = get(&editor, "/api/templates").await;
    assert_eq!(status, 200);
    for job in examples.as_array().unwrap() {
        let job: quantxzemo::config::Job = serde_json::from_value(job.clone())?;
        job.compile()?;
    }
    let payload = json!({"job":examples[2]});
    assert_eq!(
        call(&router, &viewer, "POST", "/api/jobs", payload.clone())
            .await
            .0,
        403
    );
    let (status, result) = call(&router, &editor, "POST", "/api/jobs", payload).await;
    assert_eq!(status, 202, "{result}");
    let path = format!("/api/jobs/{}", result["id"].as_str().unwrap());
    assert_eq!(get(&other, &path).await.0, 404);
    assert_eq!(
        call(&router, &other, "DELETE", &path, Value::Null).await.0,
        404
    );
    assert_eq!(get(&other, &format!("{path}/files/job.json")).await.0, 404);
    assert!(jobs::once(&db).await?);
    let replay = json!({"job_id":result["id"]});
    assert_eq!(
        call(&router, &other, "POST", "/api/execution", replay.clone())
            .await
            .0,
        404
    );
    assert_eq!(
        call(&router, &viewer, "POST", "/api/execution", replay.clone())
            .await
            .0,
        403
    );
    let (status, view) = call(&router, &editor, "POST", "/api/execution", replay.clone()).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["cash"], 1016.379);
    assert_eq!(view["fills"], 4);
    assert_eq!(
        call(&router, &editor, "POST", "/api/execution", replay)
            .await
            .1,
        view
    );
    assert_eq!(get(&other, "/api/execution").await.1, json!([]));
    let files = format!("{path}/files");
    assert_eq!(
        get(&viewer, &format!("{files}/summary.json")).await.1["cash"],
        1016.379
    );
    assert_eq!(get(&other, &format!("{files}/trades.parquet")).await.0, 404);
    assert_eq!(get(&editor, &format!("{files}/app.sqlite3")).await.0, 404);
    assert_eq!(
        get(&viewer, &format!("{files}/trades.parquet")).await.0,
        200
    );
    assert_eq!(
        call(
            &router,
            &editor,
            "DELETE",
            "/api/auth/shares",
            json!({"username":"viewer"})
        )
        .await
        .0,
        204
    );
    assert_eq!(get(&viewer, &path).await.0, 401);
    assert_eq!(
        call(&router, &editor, "POST", "/api/auth/logout", Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(get(&editor, &path).await.0, 401);
    Ok(())
}
