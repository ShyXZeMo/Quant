//! Read-only, attempt-scoped progress from the one authoritative replay.
use super::{Lease, Preparation};
use crate::{backtest, config::Job, storage::Store, workspace::Access};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

mod timeline;
pub(super) use timeline::observe;
pub(crate) use timeline::{Query, read};
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Display {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replay: Option<timeline::Head>,
    pub(super) loaded_from: Option<i64>,
    pub(super) transfer: Option<Transfer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) activity: Option<Activity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Activity {
    pub label: String,
    pub done: u64,
    pub total: u64,
}

impl Display {
    pub(crate) fn message(&self) -> Option<String> {
        if let Some(file) = &self.transfer {
            let label = if file.received == file.total {
                "校验 Gate 成交月档"
            } else {
                "下载 Gate 成交月档"
            };
            return Some(format!(
                "{label} · {} {} · {:.1} / {:.1} MiB",
                file.symbol,
                file.month,
                file.received as f64 / 1048576.,
                file.total as f64 / 1048576.
            ));
        }
        self.activity.as_ref().map(|work| {
            if work.total > 0 {
                format!("{} · {} / {}", work.label, work.done, work.total)
            } else {
                work.label.clone()
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Transfer {
    pub symbol: String,
    pub month: String,
    pub received: u64,
    pub total: u64,
}

pub(super) async fn save(
    db: &mut sqlx::SqliteConnection,
    lease: &Lease,
    preview: &Display,
) -> Result<()> {
    let payload = serde_json::to_string(preview)?;
    sqlx::query("INSERT INTO desk_replay_progress(job_id,attempt,payload)
        SELECT j.id,j.attempt,? FROM jobs j JOIN desk_runs d ON j.id=d.job_id AND j.workspace=d.workspace
        WHERE j.id=? AND j.workspace=? AND j.attempt=? AND j.status='running' AND j.lease_until>unixepoch()
        ON CONFLICT(job_id) DO UPDATE SET payload=excluded.payload,attempt=excluded.attempt
        WHERE payload<>excluded.payload OR attempt<>excluded.attempt")
        .bind(payload).bind(&lease.id).bind(&lease.workspace).bind(&lease.attempt).execute(db).await?;
    Ok(())
}

pub(super) async fn publish(db: &Store, lease: &Lease, view: &Display) -> Result<()> {
    let _guard = db.write_guard()?;
    let mut connection = db.app.acquire().await?;
    save(&mut connection, lease, view).await
}
