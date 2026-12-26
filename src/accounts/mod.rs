//! Browser accounts own a private workspace. Login names never become filesystem paths.
pub(crate) mod invitations;
mod password;
mod sharing;
pub(crate) use sharing::Space;

use crate::{
    storage::Store,
    workspace::{Access, path_id},
};
use anyhow::{Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) const SESSION_SECONDS: i64 = 12 * 60 * 60;

#[derive(Clone, Serialize)]
pub(crate) struct Principal {
    pub username: String,
    pub home: String,
    pub admin: bool,
    pub owner: String,
    #[serde(flatten)]
    pub access: Access,
}

pub(crate) fn digest(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

pub(crate) fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Store {
    /// Register an owner exactly once. Only an explicit, verified desktop
    /// upgrade may bind the old local workspace. New identifiers are random.
    pub(crate) async fn register(
        &self,
        username: &str,
        password: String,
        legacy: bool,
        policy: &invitations::Registration,
        code: &str,
    ) -> Result<Option<String>> {
        let (username, canonical) = password::name(username)?;
        let verifier = password::hash(password).await?;
        let _guard = self.write_guard()?;
        let mut tx = self.auth.begin_with("BEGIN IMMEDIATE").await?;
        let admin = policy.redeem(&mut tx, code).await?;
        let workspace = if legacy {
            let unclaimed: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT 1 FROM accounts WHERE workspace='local')",
            )
            .fetch_one(&mut *tx)
            .await?;
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id='local')")
                    .fetch_one(&self.app)
                    .await?;
            ensure!(unclaimed && exists, "旧工作区已绑定或不存在，请刷新页面");
            "local".to_owned()
        } else {
            format!("u-{}", Uuid::new_v4().simple())
        };
        let created = sqlx::query(
            "INSERT INTO accounts(workspace, username, canonical, verifier)
             VALUES(?,?,?,?) ON CONFLICT(canonical) DO NOTHING",
        )
        .bind(&workspace)
        .bind(username)
        .bind(canonical)
        .bind(verifier)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if created == 0 {
            return Ok(None);
        }
        if admin {
            sqlx::query("INSERT INTO administrators(workspace) VALUES(?)")
                .bind(&workspace)
                .execute(&mut *tx)
                .await?;
        }
        if !legacy {
            sqlx::query("INSERT INTO workspaces(id) VALUES(?)")
                .bind(&workspace)
                .execute(&self.app)
                .await?;
        }
        let raw = create_session(&mut tx, &workspace).await?;
        tx.commit().await?;
        Ok(Some(raw))
    }

    pub(crate) async fn login(&self, username: &str, password: String) -> Result<Option<String>> {
        let (_, canonical) = password::name(username)?;
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT workspace, verifier FROM accounts WHERE canonical=?")
                .bind(&canonical)
                .fetch_optional(&self.auth)
                .await?;
        if !password::verify(password, row.as_ref().map(|r| r.1.clone())).await? {
            return Ok(None);
        }
        let Some((workspace, verifier)) = row else {
            return Ok(None);
        };
        let _guard = self.write_guard()?;
        let mut tx = self.auth.begin_with("BEGIN IMMEDIATE").await?;
        // An intervening password change must also block this pending login.
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE workspace=? AND verifier=?)",
        )
        .bind(&workspace)
        .bind(verifier)
        .fetch_one(&mut *tx)
        .await?;
        if !current {
            return Ok(None);
        }
        let raw = create_session(&mut tx, &workspace).await?;
        tx.commit().await?;
        Ok(Some(raw))
    }

    pub(crate) async fn session(&self, raw: &str) -> Result<Option<Principal>> {
        if raw.len() != 64 || !raw.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let row: Option<(String, String, String, String, bool)> = sqlx::query_as(
            "SELECT user.username, s.home, owner.username, s.active,
                 EXISTS(SELECT 1 FROM administrators WHERE workspace=s.home)
             FROM sessions s JOIN accounts user ON user.workspace=s.home
             JOIN accounts owner ON owner.workspace=s.active
             WHERE s.digest=? AND s.expires>unixepoch() AND
                (s.home=s.active OR EXISTS(SELECT 1 FROM shares WHERE owner=s.active AND viewer=s.home))"
        ).bind(digest(raw)).fetch_optional(&self.auth).await?;
        Ok(row
            .filter(|(_, home, _, workspace, _)| path_id(home) && path_id(workspace))
            .map(|(username, home, owner, workspace, admin)| {
                let role = if home == workspace {
                    "editor"
                } else {
                    "viewer"
                }
                .into();
                Principal {
                    username,
                    admin,
                    home,
                    owner,
                    access: Access { workspace, role },
                }
            }))
    }

    pub(crate) async fn logout(&self, raw: &str) -> Result<()> {
        let _guard = self.write_guard()?;
        sqlx::query("DELETE FROM sessions WHERE digest=?")
            .bind(digest(raw))
            .execute(&self.auth)
            .await?;
        Ok(())
    }

    pub(crate) async fn change_password(
        &self,
        home: &str,
        current: String,
        next: String,
    ) -> Result<()> {
        ensure!(current != next, "新密码须与当前密码不同");
        let old: String = sqlx::query_scalar("SELECT verifier FROM accounts WHERE workspace=?")
            .bind(home)
            .fetch_one(&self.auth)
            .await?;
        ensure!(
            password::verify(current, Some(old.clone())).await?,
            "当前密码不正确"
        );
        let verifier = password::hash(next).await?;
        let _guard = self.write_guard()?;
        let mut tx = self.auth.begin_with("BEGIN IMMEDIATE").await?;
        // The database trigger revokes all pairings with the password update.
        let changed =
            sqlx::query("UPDATE accounts SET verifier=? WHERE workspace=? AND verifier=?")
                .bind(verifier)
                .bind(home)
                .bind(old)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        ensure!(changed == 1, "密码已修改，请重新登录");
        sqlx::query("DELETE FROM sessions WHERE home=?")
            .bind(home)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn create_session(tx: &mut sqlx::SqliteConnection, workspace: &str) -> Result<String> {
    let raw = token();
    sqlx::query("DELETE FROM sessions WHERE expires<=unixepoch()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO sessions(digest,home,active,expires) VALUES(?,?,?,unixepoch()+?)")
        .bind(digest(&raw))
        .bind(workspace)
        .bind(workspace)
        .bind(SESSION_SECONDS)
        .execute(&mut *tx)
        .await?;
    Ok(raw)
}
