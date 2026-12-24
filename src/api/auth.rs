//! Browser lifecycle. The session identifier is sent only in an HttpOnly cookie.
use super::{
    Api, Failure,
    guard::{cookie, set_cookie},
    upgrade::Upgrade,
};
use crate::{
    accounts::{Principal, SESSION_SECONDS, Space},
    storage::Store,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;

pub(super) fn public() -> Router<Store> {
    Router::new()
        .route("/auth/register", post(register))
        .route("/auth/login", post(login))
        .route("/auth/options", get(super::upgrade::options))
        .layer(DefaultBodyLimit::max(4096))
}

pub(super) fn private() -> Router<Store> {
    Router::new()
        .route(
            "/me",
            get(|Extension(user): Extension<Principal>| async { Json(user) }),
        )
        .route("/auth/logout", post(logout))
        .route("/auth/password", post(change_password))
        .route("/auth/spaces", get(spaces).post(switch))
        .route("/auth/shares", get(viewers).post(grant).delete(revoke))
        .layer(DefaultBodyLimit::max(4096))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
    #[serde(default)]
    import_local: bool,
}

async fn issue(db: &Store, headers: &HeaderMap, raw: String) -> Api<Response> {
    let user = db.session(&raw).await?.ok_or_else(Failure::missing)?;
    if let Some(old) = cookie(headers, "qx_session") {
        db.logout(old).await?;
    }
    let session = set_cookie(headers, &raw, SESSION_SECONDS);
    Ok(([(header::SET_COOKIE, session)], Json(user)).into_response())
}

async fn register(
    State(db): State<Store>,
    Extension(upgrade): Extension<Upgrade>,
    headers: HeaderMap,
    Json(credentials): Json<Credentials>,
) -> Api<Response> {
    if credentials.import_local && !upgrade.accepts(&headers) {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "旧工作区仅可从本机升级页面关联".into(),
        ));
    }
    let raw = db
        .register(
            &credentials.username,
            credentials.password,
            credentials.import_local,
        )
        .await?
        .ok_or_else(|| {
            Failure(
                StatusCode::CONFLICT,
                "用户名已注册，请登录或换一个用户名".into(),
            )
        })?;
    issue(&db, &headers, raw).await
}

async fn login(
    State(db): State<Store>,
    headers: HeaderMap,
    Json(credentials): Json<Credentials>,
) -> Api<Response> {
    let raw = db
        .login(&credentials.username, credentials.password)
        .await?
        .ok_or_else(|| Failure(StatusCode::UNAUTHORIZED, "用户名或密码不正确".into()))?;
    issue(&db, &headers, raw).await
}

fn clear(headers: &HeaderMap) -> Response {
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, set_cookie(headers, "", 0))],
    )
        .into_response()
}

async fn logout(State(db): State<Store>, headers: HeaderMap) -> Api<Response> {
    db.logout(cookie(&headers, "qx_session").unwrap_or_default())
        .await?;
    Ok(clear(&headers))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    current: String,
    next: String,
}

async fn change_password(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    headers: HeaderMap,
    Json(input): Json<Change>,
) -> Api<Response> {
    db.change_password(&user.home, input.current, input.next)
        .await?;
    Ok(clear(&headers))
}

async fn spaces(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
) -> Api<Json<Vec<Space>>> {
    Ok(Json(db.spaces(&user.home).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    workspace: String,
}

async fn switch(
    State(db): State<Store>,
    headers: HeaderMap,
    Json(selection): Json<Selection>,
) -> Api<StatusCode> {
    let raw = cookie(&headers, "qx_session").unwrap_or_default();
    if !db.switch_space(raw, &selection.workspace).await? {
        return Err(Failure::missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn viewers(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
) -> Api<Json<Vec<String>>> {
    Ok(Json(db.viewers(&user.home).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Viewer {
    username: String,
}

async fn grant(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Json(input): Json<Viewer>,
) -> Api<StatusCode> {
    db.set_viewer(&user.home, &input.username, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Json(input): Json<Viewer>,
) -> Api<StatusCode> {
    db.set_viewer(&user.home, &input.username, false).await?;
    Ok(StatusCode::NO_CONTENT)
}
