//! A device grant can only be minted by the plugin-binding service.
use crate::{storage::Store, workspace::Access};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub(crate) enum Scope {
    Read,
    Research,
    Confirm,
}
impl Scope {
    pub(super) fn permits(self, need: Self) -> bool {
        need == Self::Read || self == Self::Confirm || self == need
    }
}
#[derive(Serialize, FromRow)]
struct Log {
    action: String,
    subject: String,
    status: String,
    created: i64,
}

pub(crate) async fn activity(db: &Store, a: &Access) -> Result<Value> {
    ensure!(a.can_write(), "只允许个人工作区管理外部 AI");
    let recent: Vec<Log> = sqlx::query_as(
        "SELECT action,subject,status,created FROM ai_log WHERE home=? ORDER BY seq DESC LIMIT 15",
    )
    .bind(&a.workspace)
    .fetch_all(&db.auth)
    .await?;
    Ok(json!({"recent":recent}))
}
pub(super) struct Grant {
    pub access: Access,
    pub scope: Scope,
    pub id: String,
    pub remote: super::remote::Identity,
}
impl Grant {
    pub async fn current(&self, db: &Store) -> Result<()> {
        self.remote.current(db, self).await
    }
    pub async fn begin(&self, db: &Store, action: &str, subject: &str, need: Scope) -> Result<i64> {
        let _guard = db.write_guard()?;
        let mut tx = db.auth.begin_with("BEGIN IMMEDIATE").await?;
        let allowed = self.scope.permits(need);
        let seq = self
            .remote
            .log(&mut tx, self, action, subject, allowed)
            .await?;
        if seq % 32 == 0 {
            sqlx::query("DELETE FROM ai_log WHERE home=?1 AND seq < (SELECT seq FROM ai_log WHERE home=?1 ORDER BY seq DESC LIMIT 1 OFFSET 999)")
                .bind(&self.access.workspace).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        ensure!(
            allowed,
            "当前连接未授权此操作，请在工作台「外部 AI」中查看权限"
        );
        Ok(seq)
    }
    pub async fn finish(&self, db: &Store, seq: i64, status: &str) -> Result<()> {
        let _guard = db.write_guard()?;
        sqlx::query("UPDATE ai_log SET status=? WHERE seq=? AND home=?")
            .bind(status)
            .bind(seq)
            .bind(&self.access.workspace)
            .execute(&db.auth)
            .await?;
        Ok(())
    }
}
