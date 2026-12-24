//! Owners explicitly share read access with an existing account.
use super::{digest, password};
use crate::storage::Store;
use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct Space {
    workspace: String,
    username: String,
}

impl Store {
    pub(crate) async fn spaces(&self, home: &str) -> Result<Vec<Space>> {
        Ok(sqlx::query_as(
            "SELECT workspace,username FROM accounts WHERE workspace=? OR
             workspace IN (SELECT owner FROM shares WHERE viewer=?) ORDER BY workspace<>?,username",
        )
        .bind(home)
        .bind(home)
        .bind(home)
        .fetch_all(&self.auth)
        .await?)
    }

    pub(crate) async fn switch_space(&self, raw: &str, workspace: &str) -> Result<bool> {
        let _guard = self.write_guard()?;
        Ok(sqlx::query(
            "UPDATE sessions SET active=? WHERE digest=? AND expires>unixepoch()
             AND (home=? OR EXISTS(SELECT 1 FROM shares WHERE owner=? AND viewer=sessions.home))",
        )
        .bind(workspace)
        .bind(digest(raw))
        .bind(workspace)
        .bind(workspace)
        .execute(&self.auth)
        .await?
        .rows_affected()
            == 1)
    }

    pub(crate) async fn viewers(&self, owner: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT username FROM shares JOIN accounts ON workspace=viewer WHERE owner=? ORDER BY username"
        ).bind(owner).fetch_all(&self.auth).await?)
    }

    pub(crate) async fn set_viewer(&self, owner: &str, username: &str, allow: bool) -> Result<()> {
        let (_, canonical) = password::name(username)?;
        let _guard = self.write_guard()?;
        let mut tx = self.auth.begin_with("BEGIN IMMEDIATE").await?;
        let target: Option<String> =
            sqlx::query_scalar("SELECT workspace FROM accounts WHERE canonical=?")
                .bind(canonical)
                .fetch_optional(&mut *tx)
                .await?;
        let viewer = target.ok_or_else(|| anyhow::anyhow!("未找到该账号，请先注册"))?;
        ensure!(owner != viewer, "无需给自己授权");
        if allow {
            sqlx::query("INSERT OR IGNORE INTO shares(owner,viewer) VALUES(?,?)")
                .bind(owner)
                .bind(viewer)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM shares WHERE owner=? AND viewer=?")
                .bind(owner)
                .bind(&viewer)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM sessions WHERE home=? AND active=?")
                .bind(&viewer)
                .bind(owner)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
