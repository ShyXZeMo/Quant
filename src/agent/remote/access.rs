//! A network credential never doubles as a desktop grant. Resolve the actor,
//! selected workspace and sharing relationship on each individual request.
use super::{Grant, Scope, Store};
use crate::{
    accounts::digest,
    workspace::{Access, path_id},
};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Verified(pub(super) Arc<Grant>);
#[cfg(test)]
impl Verified {
    pub(in crate::agent) fn into_grant(self) -> Grant {
        Arc::into_inner(self.0).unwrap()
    }
}

pub(crate) struct Identity {
    pub(super) origin: String,
    pub(super) home: String,
    pub(super) username: String,
    pub(super) owner: String,
    key: String,
    pub(in crate::agent) revision: i64,
    pub(in crate::agent) public_key: Option<Vec<u8>>,
}

#[derive(sqlx::FromRow)]
struct Authorization {
    id: String,
    home: String,
    workspace: String,
    scope: Scope,
    username: String,
    owner: String,
    revision: i64,
    public_key: Option<Vec<u8>>,
}

pub(crate) async fn identify(db: &Store, origin: &str, raw: &str) -> Result<Option<Verified>> {
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let key = digest(raw);
    let row: Option<Authorization> = sqlx::query_as(
        "SELECT g.id,g.home,g.workspace,g.scope,g.revision,g.public_key,a.username,b.username AS owner
         FROM mcp_authorized g JOIN mcp_clients c ON g.client=c.id
         JOIN accounts a ON a.workspace=g.home JOIN accounts b ON b.workspace=g.workspace
         WHERE c.origin=? AND g.access_key=? AND g.expires>unixepoch()
         AND (g.home=g.workspace OR (g.scope='read' AND EXISTS
             (SELECT 1 FROM shares WHERE owner=g.workspace AND viewer=g.home)))",
    )
    .bind(origin)
    .bind(&key)
    .fetch_optional(&db.auth)
    .await?;
    let Some(g) = row else { return Ok(None) };
    ensure!(
        path_id(&g.home)
            && path_id(&g.workspace)
            && (g.scope != Scope::Confirm || (g.public_key.is_some() && g.home == g.workspace)),
        "无效的工作区授权"
    );
    let access = Access {
        workspace: g.workspace,
        role: if g.scope != Scope::Read {
            "editor"
        } else {
            "viewer"
        }
        .into(),
    };
    Ok(Some(Verified(Arc::new(Grant {
        id: g.id,
        scope: g.scope,
        access,
        remote: Identity {
            origin: origin.into(),
            home: g.home,
            username: g.username,
            owner: g.owner,
            key,
            revision: g.revision,
            public_key: g.public_key,
        },
    }))))
}

impl Identity {
    pub(in crate::agent) fn shared(&self, grant: &Grant) -> bool {
        self.home != grant.access.workspace
    }
    pub(in crate::agent) fn info(&self, grant: &Grant, direct: bool) -> Value {
        json!({"connected":true,"version":crate::VERSION,"server":self.origin,
        "account":self.username,"workspace_owner":self.owner,"shared":self.shared(grant),"scope":grant.scope,
        "client_id":code(&grant.id),"direct_execution":direct,"interactive_confirmation":false,"live_trading":direct,"connection_revision":self.revision,"timezone":"UTC"})
    }
    pub(in crate::agent) fn live_origin(&self) -> &str {
        &self.origin
    }
    pub(in crate::agent) fn profile_actor(&self) -> &str {
        &self.username
    }
    pub(super) fn profile(&self) -> Result<Value> {
        let id = crate::domain::fingerprint(&("qx-profile-v1", &self.origin, &self.home))?;
        Ok(
            json!({"id":id,"name":self.username,"nickname":format!("{} · {}",self.username,self.origin.trim_start_matches("https://"))}),
        )
    }
    async fn check(&self, db: &mut sqlx::SqliteConnection, grant: &Grant) -> Result<()> {
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(
          SELECT 1 FROM mcp_authorized g JOIN mcp_clients c ON c.id=g.client WHERE g.id=? AND g.home=?
          AND g.workspace=? AND g.scope=? AND g.revision=? AND g.access_key=? AND g.expires>unixepoch()
          AND c.origin=? AND (g.home=g.workspace OR (g.scope='read' AND EXISTS
          (SELECT 1 FROM shares WHERE owner=g.workspace AND viewer=g.home))))")
          .bind(&grant.id).bind(&self.home).bind(&grant.access.workspace).bind(grant.scope).bind(self.revision).bind(&self.key).bind(&self.origin)
          .fetch_one(db).await?;
        ensure!(ok, "连接已变化，请重新选择账号和工作区");
        Ok(())
    }
    pub(in crate::agent) async fn current(&self, db: &Store, grant: &Grant) -> Result<()> {
        self.check(&mut *db.auth.acquire().await?, grant).await
    }
    pub(in crate::agent) async fn log(
        &self,
        tx: &mut sqlx::SqliteConnection,
        g: &Grant,
        action: &str,
        subject: &str,
        allowed: bool,
    ) -> Result<i64> {
        self.check(tx, g).await?;
        sqlx::query("UPDATE mcp_grants SET used=unixepoch() WHERE id=? AND (used IS NULL OR used<unixepoch()-30)")
            .bind(&g.id).execute(&mut *tx).await?;
        let detail = format!("{} · {} · {}", self.username, code(&g.id), subject);
        sqlx::query_scalar(
            "INSERT INTO ai_log(home,action,subject,status) VALUES(?,?,?,?) RETURNING seq",
        )
        .bind(&g.access.workspace)
        .bind(action)
        .bind(detail.trim_end_matches(" · "))
        .bind(if allowed { "started" } else { "denied" })
        .fetch_one(tx)
        .await
        .context("无法记录远程操作")
    }
}

pub(in crate::agent) fn code(id: &str) -> String {
    let value = id.chars().take(12).collect::<String>().to_ascii_uppercase();
    value
        .as_bytes()
        .chunks(4)
        .map(String::from_utf8_lossy)
        .collect::<Vec<_>>()
        .join("-")
}
