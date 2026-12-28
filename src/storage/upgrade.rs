//! Shared by the web updater and the independent, read-only site launcher.
//! The launcher may still be reading an installation from before 0.4.4.
use anyhow::{Result, bail};
use sqlx::SqliteConnection;

pub(crate) const LEGACY: &str = include_str!("legacy_receipts.sql");
pub(crate) const PENDING: &str = include_str!("pending_dispatch.sql");

pub(crate) async fn has_reviews(db: &mut SqliteConnection) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='desk_reviewed_receipts')")
        .fetch_one(db).await?)
}

pub(crate) async fn ensure_idle(db: &mut SqliteConnection) -> Result<()> {
    let reviewed = if has_reviews(db).await? {
        "SELECT * FROM desk_reviewed_receipts"
    } else {
        LEGACY
    };
    // One statement for a coherent view. Only built-in SQL fragments are used.
    let sql = format!("WITH checked_receipts AS ({reviewed}), pending AS ({PENDING})
        SELECT CASE
        WHEN EXISTS(SELECT 1 FROM desk_tasks WHERE state IN('starting','running','reconcile')) THEN 1
        WHEN EXISTS(SELECT 1 FROM pending) THEN 2
        WHEN EXISTS(SELECT 1 FROM desk_live_reviews WHERE task_id IS NULL AND created>=unixepoch()-300) THEN 3
        WHEN EXISTS(SELECT 1 FROM jobs WHERE status IN('queued','running') OR lease_until>unixepoch()) THEN 4
        WHEN EXISTS(SELECT 1 FROM desk_follows WHERE enabled=1 OR lease_until>unixepoch()) THEN 5
        ELSE 0 END");
    match sqlx::query_scalar::<_, i64>(&sql).fetch_one(db).await? {
        0 => Ok(()),
        1 => bail!("有启动中、运行中或待对账的交易任务，请在空闲时更新"),
        2 => bail!("有未完成核对的交易所委托，暂不更新"),
        3 => bail!("有待启动的实盘确认，请在确认结束或过期后更新"),
        4 => bail!("有排队或运行中的回测，请在空闲时更新"),
        _ => bail!("有自动回测任务，请先暂停并等待任务结束"),
    }
}
