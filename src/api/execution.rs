//! A browser can replay its own completed jobs into isolated paper ledgers.
//! No HTTP request can select a venue account, a server path or a live adapter.
use super::{Api, Failure};
use crate::{
    backtest,
    config::Job,
    storage::{Store, read_json},
    trading::{Trader, View},
    workspace::Access,
};
use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::Deserialize;
use tokio::sync::Semaphore;

static PAPER_REPLAY: Semaphore = Semaphore::const_new(1);

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Vec<View>>> {
    Ok(Json(db.execution_views(&a).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Replay {
    job_id: String,
}

pub(super) async fn replay(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Replay>,
) -> Api<Json<View>> {
    let path = db
        .report_path(&a, &input.job_id)
        .await?
        .ok_or_else(Failure::missing)?;
    let _permit = PAPER_REPLAY.try_acquire().map_err(|_| {
        Failure(
            StatusCode::TOO_MANY_REQUESTS,
            "已有模拟回放正在运行，请稍后再试".into(),
        )
    })?;
    let job = tokio::task::spawn_blocking(move || -> anyhow::Result<Job> {
        backtest::verify(&path)?;
        read_json(&path.join("job.json"))
    })
    .await
    .map_err(anyhow::Error::from)??;
    db.check_basis(&a, &job).await?;
    let account = format!("run-{}", input.job_id);
    let trader = Trader::open(&db, &a.workspace, &account, &job, false, false).await?;
    Ok(Json(trader.run(&job, None).await?))
}
