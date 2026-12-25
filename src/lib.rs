//! QuantXZeMo — independent strategy compiler, event-driven execution and storage.
#![forbid(unsafe_code)]

mod accounts;
pub mod agent;
pub mod api;
pub mod backtest;
pub mod config;
pub mod domain;
pub mod engine;
pub mod exchange;
pub mod jobs;
pub mod learning;
pub mod market;
pub mod storage;
pub mod strategy;
pub mod trading;
pub mod workbench;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Change when decision semantics or the saved state become incompatible.
/// UI, authentication and packaging releases must not invalidate existing ledgers.
pub const ENGINE_VERSION: &str = "0.3.0";
