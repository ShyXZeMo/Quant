//! The terminal and research UI use one workspace and one execution engine.
mod accounts;
mod agent;
mod calibrated;
mod candidates;
mod catalog;
mod follow;
mod market;
mod paper;
mod research;
mod series;
mod signals;

use super::{Api, Failure};
use crate::storage::Store;
use axum::{
    Router,
    routing::{get, post},
};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/agent", get(agent::state))
        .route("/accounts", get(accounts::list))
        .route("/accounts/save", post(accounts::save))
        .route("/accounts/remove", post(accounts::remove))
        .route("/accounts/verify", post(accounts::verify))
        .route("/runner/limits", get(market::leverage))
        .route("/runner/preview", post(paper::preview))
        .route("/runner/prepare", post(paper::prepare))
        .route("/runner/review", post(paper::review))
        .route("/runner/batch", post(paper::batch))
        .route("/runner/reconcile", post(paper::reconcile))
        .route("/runners", get(paper::list))
        .route("/runner/history", get(paper::history))
        .route("/runner/funding", get(paper::funding))
        .route("/runner/start", post(paper::start))
        .route("/runner/stop", post(paper::stop))
        .route("/runner/remove", post(paper::remove))
        .route("/jobs", get(research::list))
        .route("/job", get(research::read))
        .route("/job/status", get(research::status))
        .route("/job/timeline", get(research::timeline))
        .route("/job/evidence", get(research::evidence))
        .route("/job/entry-review", get(research::entry_review))
        .route("/job/signals", get(research::markers))
        .route("/backtest", post(research::submit))
        .route("/job/rerun", post(research::rerun))
        .route("/job/versions", get(research::versions))
        .route("/job/restore-profile", post(research::restore))
        .route("/follows", get(follow::index))
        .route("/follow", get(follow::read).post(follow::start))
        .route("/follow/control", post(follow::change))
        .route("/jobs/cancel", post(research::cancel))
        .route("/jobs/delete", post(research::remove))
        .route("/terminal/signals", post(signals::signals))
        .route("/terminal/candidates", post(candidates::markers))
        .route("/terminal/preview", post(signals::preview))
        .route("/symbols", get(market::symbols))
        .route("/range", post(research::range))
        .route("/events", get(market::feed))
        .route("/events/refresh", post(market::refresh))
        .route("/event-study", post(market::study))
        .route("/overview", get(market::overview))
        .route("/terminal/candles", get(market::candles))
        .route("/terminal/live", get(market::live))
        .route("/terminal/overview", get(market::candles))
        .route("/terminal/prices", get(market::prices))
        .route("/terminal/prints", get(market::prints))
        .route("/calibrated", post(calibrated::upload))
        .route("/calibrated/{id}", get(calibrated::status))
        .route("/profiles", get(catalog::get))
        .route("/profiles/templates", get(catalog::templates))
        .route(
            "/profiles/sources",
            get(catalog::sources).post(catalog::training),
        )
        .route("/profiles/normalize", post(catalog::normalize))
        .route("/profiles/compile", post(catalog::compile_script))
        .route("/profiles/source", post(catalog::source))
        .route("/profiles/save", post(catalog::save))
        .route("/profiles/a3/save", post(catalog::save))
        .route("/profiles/activate", post(catalog::activate))
        .route("/profiles/delete", post(catalog::remove))
        .route("/profiles/a3/delete", post(catalog::remove))
        .route("/profiles/versions", get(catalog::versions))
        .route("/profiles/restore", post(catalog::restore))
        .route("/indicators/save", post(catalog::indicators))
        .route("/indicator-series", post(series::calculate))
}

fn interval(unit: &str) -> anyhow::Result<u32> {
    Ok(match unit {
        "1s" => 1,
        "5s" => 5,
        "10s" => 10,
        "15s" => 15,
        "30s" => 30,
        "1m" => 60,
        "3m" => 180,
        "5m" => 300,
        "15m" => 900,
        "30m" => 1800,
        "1h" => 3600,
        "2h" => 7200,
        "4h" => 14400,
        "6h" => 21600,
        "8h" => 28800,
        "12h" => 43200,
        "1d" | "1D" => 86400,
        "1w" | "1W" => 604800,
        _ => anyhow::bail!("不支持的图表周期 {unit}"),
    })
}
