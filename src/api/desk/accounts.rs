use super::Api;
use crate::{
    storage::Store,
    workbench::{
        accounts::{self, Account, Edit, Target},
        connected,
    },
    workspace::Access,
};
use anyhow::ensure;
use axum::{Extension, Json, extract::State, http::HeaderMap};
use serde_json::{Value, json};

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Value>> {
    let runner = crate::workbench::supervisor::status(&db).await?;
    Ok(Json(
        json!({"accounts":accounts::list(&db,&a).await?,"live_enabled":runner.live && a.can_write(),"live_access":runner.live_access(a.can_write()),"owner_confirmation":runner.owner_confirmation && a.can_write(),"runner_online":runner.online}),
    ))
}
pub(super) fn secure(headers: &HeaderMap) -> anyhow::Result<()> {
    let uri = headers
        .get("origin")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.parse::<axum::http::Uri>().ok());
    ensure!(
        uri.is_some_and(|u| u.scheme_str() == Some("https")
            || matches!(u.host(), Some("127.0.0.1" | "localhost" | "[::1]"))),
        "请在本机或可信 HTTPS 工作台绑定交易所 API"
    );
    Ok(())
}
pub(super) async fn save(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    input: Result<Json<Edit>, axum::extract::rejection::JsonRejection>,
) -> Api<Json<Account>> {
    // Never echo a malformed field, path or value from a credential payload.
    let Json(input) =
        input.map_err(|_| anyhow::anyhow!("账户数据格式不正确，请检查平台和 API 字段"))?;
    if input.credentials.is_some() {
        secure(&h)?;
    }
    Ok(Json(accounts::save(&db, &a, input).await?))
}
pub(super) async fn remove(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Target>,
) -> Api<Json<Value>> {
    accounts::remove(&db, &a, &q).await?;
    Ok(Json(json!({"removed":q.id})))
}
pub(super) async fn verify(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(target): Json<Target>,
) -> Api<Json<Account>> {
    secure(&h)?;
    Ok(Json(connected::verify(&db, &a, &target).await?))
}
