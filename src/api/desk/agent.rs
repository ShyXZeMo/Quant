//! The browser manages plugin grants via /mcp. Only the operation log is exposed here.
use super::Api;
use crate::{accounts::Principal, agent::device, storage::Store};
use axum::{Extension, Json, extract::State};
use serde_json::Value;

pub(super) async fn state(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
) -> Api<Json<Value>> {
    if user.home != user.access.workspace {
        return Err(anyhow::anyhow!("仅限个人工作区").into());
    }
    Ok(Json(device::activity(&db, &user.access).await?))
}
