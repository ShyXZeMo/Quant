use super::{Api, Failure};
use crate::{
    domain::{Bar, Instrument},
    market::archive::{self, Archive},
    storage::Store,
    workspace::Access,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Upload {
    instrument: Instrument,
    interval_secs: u32,
    bars: Vec<Bar>,
}

pub(super) async fn upload(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(data): Json<Upload>,
) -> Api<Json<Archive>> {
    let archive = tokio::task::spawn_blocking(move || {
        let _guard = db.write_guard()?;
        archive::create(
            &db.workspace(&a.workspace).join("inputs"),
            &data.instrument,
            data.interval_secs,
            data.bars.into_iter().map(Ok),
        )
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(archive))
}

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Value>> {
    let value = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        Ok(json!({"shared":archive::list(&db.public_archives())?,
            "private":archive::list(&db.workspace(&a.workspace).join("inputs"))?}))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(value))
}

#[derive(Deserialize)]
pub(super) struct Range {
    from: i64,
    to: i64,
}

pub(super) async fn events(
    State(db): State<Store>,
    Query(q): Query<Range>,
) -> Api<Json<Vec<crate::market::Event>>> {
    Ok(Json(
        crate::market::collector::events(&db, q.from, q.to).await?,
    ))
}

#[derive(Deserialize)]
pub(super) struct Window {
    limit: Option<usize>,
    before: Option<i64>,
}

pub(super) async fn series(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path(id): Path<String>,
    Query(q): Query<Window>,
) -> Api<Json<Vec<Bar>>> {
    let root = db.archive_root(&a.workspace, Some(&id))?;
    if !root.join(&id).is_dir() {
        return Err(Failure::missing());
    }
    let bars = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        archive::window(&root, &id, q.before, q.limit.unwrap_or(500).clamp(1, 2000))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(bars))
}
