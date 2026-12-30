//! Stable, versioned editable inputs for the terminal. Execution consumes an
//! independently validated, immutable strategy snapshot, never editor state.
pub mod accounts;
pub mod assignments;
pub(crate) mod binance_daily;
pub(crate) mod calibrated;
pub mod calibration;
pub mod catalog;
pub mod connected;
pub(crate) mod consent;
pub(crate) mod contracts;
pub(crate) mod cross;
pub(crate) mod direct;
mod dispatch;
pub(crate) mod feeds;
pub(crate) mod follow;
pub(crate) mod funding;
mod history;
mod incident;
pub(crate) mod inputs;
pub(crate) mod interest;
mod isolation;
mod layered;
mod library;
pub(crate) mod live;
pub mod news;
pub mod paper;
mod presets;
pub(crate) mod profile;
pub mod quotes;
mod recovery;
pub mod replay;
pub mod report;
pub mod study;
pub mod supervisor;
pub mod tape;
mod ticks;

mod recipe;
mod score;
mod stages;
fn sizing(v: &serde_json::Value) -> anyhow::Result<crate::strategy::Sizing> {
    let mut v = v.clone();
    if v["method"] == "kelly" && v["min_trades"].is_number() {
        v["method"] = serde_json::json!("historical");
    }
    Ok(serde_json::from_value(v)?)
}
