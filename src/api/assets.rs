use super::{Api, Failure};
use crate::{
    domain::Bar,
    storage::{
        Store,
        assets::{Change, Document, Entry},
    },
    strategy::{Imported, Indicator, Inspection, Library, Plan, Strategy, import_strategy},
    workspace::Access,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub(super) struct Version {
    #[serde(default)]
    draft: bool,
    revision: Option<i64>,
}

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Vec<Entry>>> {
    Ok(Json(db.catalog(&a).await?))
}

pub(super) async fn history(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path((kind, id)): Path<(String, String)>,
) -> Api<Json<Vec<Entry>>> {
    Ok(Json(db.history(&a, &kind, &id).await?))
}

pub(super) async fn read(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path((kind, id)): Path<(String, String)>,
    Query(q): Query<Version>,
) -> Api<Json<Document>> {
    Ok(Json(
        db.document(&a, &kind, &id, q.draft, q.revision)
            .await?
            .ok_or_else(Failure::missing)?,
    ))
}

pub(super) async fn put(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path((kind, id)): Path<(String, String)>,
    Query(q): Query<Version>,
    Json(change): Json<Change>,
) -> Api<Json<Value>> {
    let revision = db
        .save(&a, &kind, &id, q.draft, &change)
        .await?
        .ok_or_else(Failure::conflict)?;
    Ok(Json(json!({"revision":revision})))
}

pub(super) async fn discard(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path((kind, id)): Path<(String, String)>,
    Query(q): Query<Version>,
) -> Api<StatusCode> {
    let rev = q
        .revision
        .filter(|_| q.draft)
        .ok_or_else(Failure::conflict)?;
    if !db.discard(&a, &kind, &id, rev).await? {
        return Err(Failure::conflict());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn validate(Json(s): Json<Strategy>) -> Api<Json<Inspection>> {
    Ok(Json(Plan::compile(&s)?.inspect()))
}
pub(super) async fn import(raw: axum::body::Bytes) -> Api<Json<Imported>> {
    Ok(Json(import_strategy(&raw)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewInput {
    indicators: Vec<Indicator>,
    bars: Vec<Bar>,
    interval_secs: u32,
}

pub(super) async fn preview(Json(input): Json<PreviewInput>) -> Api<Json<Value>> {
    if input.bars.len() > 2000 || input.indicators.len() > 128 {
        return Err(Failure(
            StatusCode::PAYLOAD_TOO_LARGE,
            "预览最多 2,000 根行情和 128 个指标".into(),
        ));
    }
    let data = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let lib = Library::compile(&input.indicators)?;
        let slots = input
            .indicators
            .iter()
            .map(|i| lib.slot(&i.id))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut tracker = lib.tracker();
        let mut prev = None;
        let mut rows = Vec::new();
        for b in input.bars {
            crate::market::validate_next(prev, b, input.interval_secs)?;
            let values = tracker.sample(&lib, b, true);
            rows.push(slots.iter().map(|&i| values[i]).collect::<Vec<_>>());
            prev = Some(b);
        }
        Ok(json!({"warmup":lib.warmup(),"nodes":lib.len(),"rows":rows}))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(data))
}
