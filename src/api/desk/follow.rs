//! Following a research snapshot is an explicit operation. Reads, logins,
//! chart changes and legacy rolling_snapshot requests never start a schedule.
use super::{
    Api,
    market::{now, source},
};
use crate::{
    jobs::Reservation,
    storage::Store,
    workbench::{
        follow,
        replay::{Request, Research},
        tape::Source,
    },
    workspace::Access,
};
use anyhow::ensure;
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub(super) struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    id: String,
    action: Action,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Pause,
    Resume,
    Save,
}

pub(super) async fn start(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(mut input): Json<Request>,
) -> Api<Json<Value>> {
    let tape = source(&db, &a, &h)?;
    let run = async {
        ensure!(
            matches!(tape, Source::Sample | Source::Public),
            "本地固定归档不支持自动回测"
        );
        ensure!(!input.lookup_only, "查询报告不会开启自动回测");
        ensure!(!input.require_daily, "币安历史日档只用于单次回测");
        input.rolling_snapshot = false;
        Research::resolve(&db, &a, &tape, input, now() - follow::PUBLISH_DELAY).await
    }
    .await?;
    let id = db.reserve_run(&a, &run, true, Reservation::Follow).await?;
    Ok(Json(follow::fetch(&db, &a, &id).await?))
}

pub(super) async fn index(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Value>> {
    Ok(Json(json!({"follows":follow::list(&db,&a).await?})))
}

pub(super) async fn read(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Id>,
) -> Api<Json<Value>> {
    Ok(Json(follow::detail(&db, &a, &q.id).await?))
}

pub(super) async fn change(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Change>,
) -> Api<Json<Value>> {
    Ok(Json(match q.action {
        Action::Pause => follow::control(&db, &a, &q.id, false).await?,
        Action::Resume => follow::control(&db, &a, &q.id, true).await?,
        Action::Save => json!({"id":follow::save(&db,&a,&q.id).await?}),
    }))
}
