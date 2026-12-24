//! Copy one short-lived approval between the signed-in workbench and a
//! separately installed client. The clipboard is never an MCP credential.
use super::{Api, Failure, Server, Site, credentials, manage};
use crate::{
    accounts::{Principal, digest, token},
    agent::device::Scope,
    storage::Store,
};
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const TTL: i64 = 300;
const PREFIX: &str = "QX1.";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Create {
        workspace: String,
        scope: Scope,
        #[serde(default)]
        acknowledge_live: bool,
    },
    Cancel {
        id: String,
    },
}

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct Pending {
    id: String,
    workspace: String,
    scope: Scope,
    expires: i64,
}

pub(super) async fn pending(
    db: &Store,
    user: &Principal,
    site: Option<&Site>,
) -> anyhow::Result<Option<Pending>> {
    let Some(site) = site else { return Ok(None) };
    Ok(sqlx::query_as(
        "SELECT id,workspace,
          CASE WHEN EXISTS(SELECT 1 FROM mcp_live_tickets WHERE binding_id=id)
               THEN 'confirm' ELSE scope END AS scope,expires FROM mcp_bindings
         WHERE home=? AND origin=? AND expires>unixepoch()",
    )
    .bind(&user.home)
    .bind(&site.0.origin)
    .fetch_optional(&db.auth)
    .await?)
}

pub(crate) async fn binding(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    site: Option<Extension<Site>>,
    headers: HeaderMap,
    Json(action): Json<Request>,
) -> Api<Json<Value>> {
    let Extension(site) = site.ok_or_else(Failure::missing)?;
    site.browser(&headers)?;
    if user.home != user.access.workspace || !user.access.can_write() {
        return Err(Failure(StatusCode::FORBIDDEN, "请先切回个人工作区".into()));
    }
    let session =
        digest(super::super::guard::cookie(&headers, "qx_session").ok_or_else(Failure::missing)?);
    let _guard = db.write_guard()?;
    let mut tx = db.auth.begin_with("BEGIN IMMEDIATE").await?;
    let data = match action {
        Request::Create {
            workspace,
            scope,
            acknowledge_live,
        } => {
            let live = scope == Scope::Confirm;
            if live != acknowledge_live || (live && workspace != user.home) {
                return Err(Failure(
                    StatusCode::FORBIDDEN,
                    "仅所有者可明确授权对话确认实盘".into(),
                ));
            }
            let base = if live { Scope::Research } else { scope };
            // Recheck all permissions inside the transaction. The name on the
            // clipboard is informational, never an input to authorization.
            let owner:Option<(String, i64)>=sqlx::query_as(
                "SELECT a.username,min(s.expires,unixepoch()+?) FROM accounts a, sessions s
                 WHERE a.workspace=? AND s.digest=? AND s.home=? AND s.active=s.home
                 AND s.expires>unixepoch() AND ((a.workspace=s.home AND ? IN ('read','research'))
                 OR (?='read' AND EXISTS(SELECT 1 FROM shares WHERE viewer=s.home AND owner=a.workspace)))")
                .bind(TTL).bind(&workspace).bind(&session).bind(&user.home).bind(base).bind(base)
                .fetch_optional(&mut *tx).await?;
            let (name, expires) = owner.ok_or_else(|| {
                Failure(
                    StatusCode::FORBIDDEN,
                    "工作区不可用，共享工作区只能选择只读".into(),
                )
            })?;
            let id = Uuid::new_v4().simple().to_string();
            let payload = json!({"endpoint":site.0.resource, "account":user.username, "workspace":name,
                "shared":user.home!=workspace, "scope":scope, "expires":expires, "ticket":token()});
            let binding = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(payload.to_string()));
            sqlx::query("DELETE FROM mcp_bindings WHERE home=? OR expires<=unixepoch()")
                .bind(&user.home)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO mcp_bindings(home,id,fingerprint,session_hash,origin,workspace,scope,expires)
                         VALUES(?,?,?,?,?,?,?,?)")
                .bind(&user.home).bind(&id).bind(digest(&binding)).bind(&session).bind(&site.0.origin)
                .bind(&workspace).bind(base).bind(expires).execute(&mut *tx).await?;
            if live {
                sqlx::query("INSERT INTO mcp_live_tickets(binding_id) VALUES(?)")
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                manage::audit(&mut tx, &user.home, &workspace, &id, "live_binding").await?;
            }
            manage::audit(&mut tx, &user.home, &workspace, &id, "binding_copy").await?;
            json!({"binding":binding,"pending":Pending{id,workspace,scope,expires}})
        }
        Request::Cancel { id } => {
            let space: Option<String> = sqlx::query_scalar(
                "DELETE FROM mcp_bindings WHERE home=? AND id=? AND origin=? RETURNING workspace",
            )
            .bind(&user.home)
            .bind(&id)
            .bind(&site.0.origin)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(space) = space {
                manage::audit(&mut tx, &user.home, &space, &id, "binding_cancel").await?;
            }
            json!({"pending":null})
        }
    };
    tx.commit().await?;
    Ok(Json(data))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Redemption {
    binding: String,
    request: String,
    disconnect: Option<String>,
    // Only the universal plugin enrolls a per-connection confirmation key.
    live_public_key: Option<String>,
}

pub(super) async fn redeem(State(s): State<Server>, Json(q): Json<Redemption>) -> Api<Json<Value>> {
    let expired = || {
        Failure(
            StatusCode::BAD_REQUEST,
            "绑定信息已失效、已使用或不属于此站点，请重新复制".into(),
        )
    };
    if !q.binding.starts_with(PREFIX) || q.binding.len() > 4096 {
        return Err(expired());
    }
    // Reject guesses before acquiring the workbench-wide writer lock.
    let key = digest(&q.binding);
    let outstanding: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mcp_bindings WHERE fingerprint=? AND origin=? AND expires>unixepoch())",
    ).bind(&key).bind(&s.site.0.origin).fetch_one(&s.db.auth).await?;
    if !outstanding {
        return Err(expired());
    }
    let input = credentials::request(&s.db, &s.site, &q.request).await?;
    if q.disconnect.as_ref().is_some_and(|key| {
        !input.redirect_uri.starts_with("http://")
            || key.len() != 64
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err(expired());
    }
    let _guard = s.db.write_guard()?;
    let mut tx = s.db.auth.begin_with("BEGIN IMMEDIATE").await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mcp_bindings b JOIN mcp_live_tickets l ON l.binding_id=b.id
         WHERE b.fingerprint=? AND b.home=b.workspace AND b.scope='research')",
    )
    .bind(&key)
    .fetch_one(&mut *tx)
    .await?;
    let public_key = match (live, q.live_public_key) {
        (false, None) => None,
        (true, Some(k))
            if input.redirect_uri.starts_with("http://127.0.0.1:") && q.disconnect.is_some() =>
        {
            let raw = URL_SAFE_NO_PAD.decode(k).map_err(|_| expired())?;
            if raw.len() != 32 || raw.iter().all(|b| *b == 0) {
                return Err(expired());
            }
            Some(raw)
        }
        _ => {
            return Err(Failure(
                StatusCode::BAD_REQUEST,
                "此权限需要支持逐次实盘确认的通用插件，请检查绑定方式".into(),
            ));
        }
    };
    // A failed OAuth request leaves the approval intact. Concurrent attempts
    // can never both consume it. Never decode or trust fields from the client.
    let grant: Option<credentials::Approval> = sqlx::query_as(
        "DELETE FROM mcp_bindings WHERE fingerprint=? AND origin=? AND expires>unixepoch()
         RETURNING session_hash,home,workspace,scope",
    )
    .bind(&key)
    .bind(&s.site.0.origin)
    .fetch_optional(&mut *tx)
    .await?;
    let approval = grant.ok_or_else(expired)?;
    let code = credentials::approve(&mut tx, &s.site, &input, approval).await?;
    if let Some(pk) = public_key {
        let changed = sqlx::query(
            "INSERT INTO mcp_live_keys(grant_id,public_key)
             SELECT id,? FROM mcp_grants WHERE code=? AND home=workspace AND scope='research'",
        )
        .bind(pk)
        .bind(digest(&code))
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(expired());
        }
    }
    if let Some(key) = q.disconnect {
        sqlx::query(
            "INSERT INTO mcp_disconnect(grant_id,fingerprint)
                     SELECT id,? FROM mcp_grants WHERE code=?",
        )
        .bind(digest(&key))
        .bind(digest(&code))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    credentials::redirect(&s.site, input, Some(code))
}
