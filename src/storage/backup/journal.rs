//! Project a *copy* of the execution ledger. Keep every decision ID, order,
//! cancellation, signal, receipt and trade balance. A stream of idle quotes
//! or valuation samples is neither a transaction nor a resumable checkpoint.
use super::{integrity, open};
use anyhow::{Result, ensure};
use sqlx::Connection;
use std::path::Path;

// Financial evidence includes the balance at an action and the final account
// balance. Keep these steps byte-for-byte, including the exchange receipt time.
const IDLE: &str = "ts <> (SELECT max(ts) FROM decisions)
    AND json_extract(step,'$.signal') IS NULL
    AND coalesce(json_array_length(step,'$.fills'),0)=0
    AND coalesce(json_array_length(step,'$.orders'),0)=0
    AND coalesce(json_array_length(step,'$.cancelled'),0)=0
    AND NOT EXISTS(SELECT 1 FROM intents WHERE decided=decisions.ts)
    AND NOT EXISTS(SELECT 1 FROM receipts WHERE accepted=decisions.ts)";

// Execution keys, account balances, positions, pending orders, risk limits,
// actual fills and the displayed final state are independent of the buffers.
const BUFFERS: &[&str] = &[
    "$.market",
    "$.last",
    "$.events",
    "$.confirmation",
    "$.shadow_confirmation",
    "$.adaptive",
    "$.qualification",
    "$.learning",
    "$.layered.prior",
    "$.layered.next",
    "$.layered.short.prior",
    "$.layered.short.next",
    "$.account.performance.recent",
];

pub(super) async fn project(path: &Path) -> Result<()> {
    let mut db = open(path, false).await?;
    sqlx::query("PRAGMA journal_mode=DELETE")
        .execute(&mut db)
        .await?;
    let mut tx = db.begin().await?;
    // Do not scan the receipts table once per candle on a long-lived ledger.
    sqlx::raw_sql(
        "CREATE INDEX IF NOT EXISTS journal_intents_at ON intents(decided);
        CREATE INDEX IF NOT EXISTS journal_receipts_at ON receipts(accepted);",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "UPDATE decisions SET bar='null',step=CASE WHEN {IDLE}
        THEN json_remove(step,'$.point') ELSE step END"
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "UPDATE machine SET state=json_set(json_remove(state,'{}'),
        '$.audit_only',json('true'))",
        BUFFERS.join("','")
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    sqlx::query("VACUUM").execute(&mut db).await?;
    db.close().await?;
    integrity(path).await
}

pub(super) async fn check(path: &Path) -> Result<()> {
    let mut db = open(path, true).await?;
    let buffers = BUFFERS
        .iter()
        .map(|p| format!("json_type(state,'{p}') IS NOT NULL"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let bad:bool=sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM decisions
        WHERE bar<>'null' OR (({IDLE}) AND json_type(step,'$.point') IS NOT NULL))
        OR EXISTS(SELECT 1 FROM machine WHERE json_type(state,'$.audit_only') IS NOT 'true' OR {buffers})"))
        .fetch_one(&mut db).await?;
    db.close().await?;
    ensure!(!bad, "交易账本仍包含行情、估值序列或引擎缓存");
    Ok(())
}
