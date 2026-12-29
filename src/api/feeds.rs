//! Public provider administration is restricted to site administrators in
//! their own writable workspace. No endpoint metadata is a strategy input.
use super::{Api, Failure};
use crate::{
    accounts::Principal,
    storage::Store,
    workbench::feeds::{Config, GroupTest, Test},
};
use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::Value;

fn require_admin(user: &Principal) -> Api<()> {
    if !user.admin || !user.access.can_write() || user.access.workspace != user.home {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "仅管理员可在自己的工作区管理行情接口".into(),
        ));
    }
    Ok(())
}
pub(super) async fn read(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
) -> Api<Json<Value>> {
    require_admin(&user)?;
    Ok(Json(Config::status(&db).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Save {
    revision: i64,
    config: Config,
}

pub(super) async fn save(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Json(input): Json<Save>,
) -> Api<Json<Value>> {
    require_admin(&user)?;
    if !input.config.save(&db, input.revision).await? {
        return Err(Failure::conflict());
    }
    Ok(Json(Config::status(&db).await?))
}
pub(super) async fn test(
    Extension(user): Extension<Principal>,
    Json(input): Json<Test>,
) -> Api<Json<Value>> {
    require_admin(&user)?;
    Ok(Json(input.run().await?))
}

pub(super) async fn group(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Json(input): Json<GroupTest>,
) -> Api<Json<Value>> {
    require_admin(&user)?;
    Ok(Json(input.run(&db).await?))
}
