use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;

pub async fn call(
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

pub async fn account(app: &Router, name: &str) -> (String, String) {
    user_session(app, name, "register").await
}

pub async fn user_session(app: &Router, name: &str, action: &str) -> (String, String) {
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
