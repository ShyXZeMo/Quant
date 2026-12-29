use crate::{
    backtest::{Summary, scan::Parameters},
    storage::Store,
    workspace::Access,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct MarketProgress {
    pub phase: Option<String>,
    pub reused: u64,
    pub fetched: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preview: Option<super::preview::Display>,
}

#[derive(Debug, FromRow, Serialize, Deserialize)]
pub struct JobRow {
    pub id: String,
    #[sqlx(json(nullable))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<MarketProgress>,
    pub name: String,
    pub status: String,
    /// A completed report restored from an upgrade summary, with no replay files.
    #[serde(default)]
    pub summary_only: bool,
    pub source_revision: Option<i64>,
    pub batch: Option<String>,
    #[sqlx(json(nullable))]
    pub parameters: Option<Parameters>,
    pub created: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    pub done: i64,
    pub total: i64,
    pub error: Option<String>,
    #[sqlx(json(nullable))]
    pub summary: Option<Summary>,
}

#[derive(Debug, FromRow)]
pub struct Lease {
    pub id: String,
    pub workspace: String,
    pub attempt: String,
    pub snapshot_sha256: String,
    pub resume_from: Option<String>,
}
impl Lease {
    pub fn path(&self, store: &Store) -> PathBuf {
        store.runs(&self.workspace).join(&self.id)
    }
    pub fn output(&self, store: &Store) -> PathBuf {
        self.path(store).join("attempts").join(&self.attempt)
    }
}

const FIELDS: &str = "id,name,status,source_revision,batch,parameters,created,started,finished,done,total,error,summary,
    (status='completed' AND EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=jobs.id)) AS summary_only,
    (SELECT json_object('phase',m.phase,'reused',m.reused,'fetched',m.fetched,
      'preview',json((SELECT payload FROM desk_replay_progress p WHERE p.job_id=m.job_id
          AND p.attempt=jobs.attempt AND jobs.status='running' AND jobs.lease_until>unixepoch())))
      FROM desk_market_jobs m WHERE m.job_id=jobs.id) AS market";

impl Store {
    pub async fn jobs(&self, access: &Access) -> Result<Vec<JobRow>> {
        self.job_page(access, None).await
    }

    /// Resolve the cursor inside the caller's workspace, including ties within one second.
    pub async fn job_page(&self, access: &Access, before: Option<&str>) -> Result<Vec<JobRow>> {
        Ok(sqlx::query_as(&format!(
            "SELECT {FIELDS} FROM jobs WHERE workspace=?1
             AND (?2 IS NULL OR (created,rowid)<(
               SELECT created,rowid FROM jobs WHERE workspace=?1 AND id=?2
             )) ORDER BY created DESC,rowid DESC LIMIT 100"
        ))
        .bind(&access.workspace)
        .bind(before)
        .fetch_all(&self.app)
        .await?)
    }

    pub async fn job(&self, access: &Access, id: &str) -> Result<Option<JobRow>> {
        Ok(sqlx::query_as(&format!(
            "SELECT {FIELDS} FROM jobs WHERE workspace=? AND id=?"
        ))
        .bind(&access.workspace)
        .bind(id)
        .fetch_optional(&self.app)
        .await?)
    }

    pub async fn cancel(&self, access: &Access, id: &str) -> Result<bool> {
        ensure!(access.can_write(), "工作区只读");
        let _guard = self.write_guard()?;
        Ok(sqlx::query(
            "UPDATE jobs SET status='cancelled',finished=unixepoch(),lease_until=NULL
            WHERE workspace=? AND id=? AND status IN ('running','queued')",
        )
        .bind(&access.workspace)
        .bind(id)
        .execute(&self.app)
        .await?
        .rows_affected()
            == 1)
    }

    pub async fn report_path(&self, access: &Access, id: &str) -> Result<Option<PathBuf>> {
        let attempt: Option<String> = sqlx::query_scalar(
            "SELECT attempt FROM jobs WHERE workspace=? AND id=? AND status='completed' AND attempt IS NOT NULL
                AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=jobs.id)",
        )
        .bind(&access.workspace)
        .bind(id)
        .fetch_optional(&self.app)
        .await?;
        Ok(attempt.map(|a| {
            self.runs(&access.workspace)
                .join(id)
                .join("attempts")
                .join(a)
        }))
    }

    /// A single global slot, workspace round-robin and FIFO within a workspace.
    /// Each lease gets its own directory, even when restarting an expired job.
    pub async fn claim(&self) -> Result<Option<Lease>> {
        let _guard = self.write_guard()?;
        let mut tx = self.app.begin_with("BEGIN IMMEDIATE").await?;
        let token = Uuid::new_v4().simple().to_string();
        let lease = sqlx::query_as::<_, Lease>(
            "UPDATE jobs SET status='running',attempt=?,lease_until=unixepoch()+30,
            started=unixepoch(),done=0,error=NULL WHERE id=(
             SELECT j.id FROM jobs j JOIN workspaces w ON w.id=j.workspace
             WHERE (j.status='queued' OR (j.status='running' AND j.lease_until<=unixepoch()))
             AND NOT EXISTS (SELECT 1 FROM jobs WHERE status='running' AND lease_until>unixepoch())
             ORDER BY w.last_turn,j.created,j.rowid LIMIT 1)
             RETURNING id,workspace,attempt,snapshot_sha256,resume_from",
        )
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(l) = &lease {
            sqlx::query("UPDATE workspaces SET last_turn=(SELECT MAX(last_turn)+1 FROM workspaces) WHERE id=?")
                .bind(&l.workspace).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(lease)
    }

    pub async fn renew(&self, lease: &Lease, done: u64) -> Result<bool> {
        let _guard = self.write_guard()?;
        Ok(sqlx::query(
            "UPDATE jobs SET done=?,lease_until=unixepoch()+30
            WHERE id=? AND attempt=? AND status='running' AND lease_until>unixepoch()",
        )
        .bind(done as i64)
        .bind(&lease.id)
        .bind(&lease.attempt)
        .execute(&self.app)
        .await?
        .rows_affected()
            == 1)
    }

    pub async fn finish(&self, lease: &Lease, result: Result<Summary>) -> Result<bool> {
        let _guard = self.write_guard()?;
        let (status, summary, error) = match result {
            Ok(s) => ("completed", Some(serde_json::to_string(&s)?), None),
            Err(e) => (
                "failed",
                None,
                Some(format!("{e:#}").chars().take(1024).collect::<String>()),
            ),
        };
        Ok(sqlx::query(
            "UPDATE jobs SET status=?1,summary=?2,error=?3,finished=unixepoch(),
            lease_until=NULL,done=CASE WHEN ?1='completed' THEN total ELSE done END
            WHERE id=?4 AND attempt=?5 AND status='running' AND lease_until>unixepoch()",
        )
        .bind(status)
        .bind(summary)
        .bind(error)
        .bind(&lease.id)
        .bind(&lease.attempt)
        .execute(&self.app)
        .await?
        .rows_affected()
            == 1)
    }
}
