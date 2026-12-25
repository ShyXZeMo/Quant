use super::{Api, Failure};
use crate::{
    jobs::{JobRow, Submission},
    storage::Store,
    workspace::Access,
};
use axum::{
    Extension, Json,
    body::Body,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    before: Option<String>,
}

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    axum::extract::Query(q): axum::extract::Query<History>,
) -> Api<Json<Vec<JobRow>>> {
    Ok(Json(db.job_page(&a, q.before.as_deref()).await?))
}
pub(super) async fn create(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(s): Json<Submission>,
) -> Api<(StatusCode, Json<Value>)> {
    let id = db.submit(&a, s).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckOptions {
    #[serde(default)]
    normalize: bool,
}

pub(super) async fn check(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    axum::extract::Query(opts): axum::extract::Query<CheckOptions>,
    Json(job): Json<crate::config::Job>,
) -> Api<Json<Value>> {
    if opts.normalize {
        db.check_basis(&a, &job).await?;
        let normalized = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
            job.compile()?;
            Ok(serde_json::to_value(job)?)
        })
        .await
        .map_err(anyhow::Error::from)??;
        return Ok(Json(normalized));
    }
    Ok(Json(json!(db.inspect_job(&a, job).await?)))
}

pub(super) async fn scan(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(s): Json<crate::jobs::Scan>,
) -> Api<(StatusCode, Json<crate::jobs::Batch>)> {
    Ok((StatusCode::ACCEPTED, Json(db.scan(&a, s).await?)))
}

pub(super) async fn basis(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path(id): Path<String>,
) -> Api<Json<crate::backtest::Basis>> {
    Ok(Json(db.basis(&a, &id).await?))
}

pub(super) async fn read(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path(id): Path<String>,
) -> Api<Json<JobRow>> {
    Ok(Json(db.job(&a, &id).await?.ok_or_else(Failure::missing)?))
}
pub(super) async fn cancel(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path(id): Path<String>,
) -> Api<StatusCode> {
    if !db.cancel(&a, &id).await? {
        return Err(Failure::missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn file(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path((id, name)): Path<(String, String)>,
) -> Api<Response> {
    if !crate::backtest::is_report_file(&name) {
        return Err(Failure::missing());
    }
    let mime = if name.ends_with(".parquet") {
        "application/vnd.apache.parquet"
    } else if name.ends_with(".jsonl") {
        "application/x-ndjson"
    } else {
        "application/json"
    };
    let path = if name == "job.json" {
        db.job(&a, &id).await?.ok_or_else(Failure::missing)?;
        db.runs(&a.workspace).join(id)
    } else {
        db.report_path(&a, &id)
            .await?
            .ok_or_else(Failure::missing)?
    };
    let file = tokio::fs::File::open(path.join(&name))
        .await
        .map_err(|_| Failure::missing())?;
    let disposition = format!("attachment; filename=\"{name}\"");
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_DISPOSITION, &disposition),
        ],
        Body::from_stream(ReaderStream::new(file)),
    )
        .into_response())
}
