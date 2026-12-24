//! Account settings. Only the signed-in actor can change a connection.
//! The owner of a shared workspace can additionally revoke access to it.
use super::{Api, Failure, Site, clients};
use crate::{
    accounts::{Principal, digest},
    agent::device::Scope,
    storage::Store,
};
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(sqlx::FromRow)]
struct Link {
    id: String,
    revision: i64,
    home: String,
    actor: String,
    workspace: String,
    owner: String,
    scope: Scope,
    redirect: String,
    origin: String,
    created: i64,
    used: Option<i64>,
}

async fn view(db: &Store, user: &Principal, site: Option<&Site>) -> anyhow::Result<Json<Value>> {
    let connections:Vec<Link>=sqlx::query_as(
        "SELECT g.id,g.revision,g.home,a.username AS actor,g.workspace,b.username AS owner,
        g.scope,c.redirect,c.origin,g.created,g.used FROM mcp_authorized g JOIN mcp_clients c ON c.id=g.client
        JOIN accounts a ON a.workspace=g.home JOIN accounts b ON b.workspace=g.workspace
        WHERE (g.home=? OR g.workspace=?) AND g.code IS NULL ORDER BY g.created DESC,g.grant_order DESC")
        .bind(&user.home).bind(&user.home).fetch_all(&db.auth).await?;
    let links:Vec<_>=connections.into_iter().map(|g|{
        let mine=g.home==user.home;
        json!({"id":g.id,"revision":g.revision,"mine":mine,"actor":g.actor,"owner":g.owner,
            "workspace":g.workspace,"scope":g.scope,"created":g.created,"used":g.used,"origin":g.origin,
            "editable":mine && site.is_some_and(|s|s.0.origin==g.origin),
            "client":clients::target(&g.redirect).unwrap_or("远程插件")})
    }).collect();
    let spaces = db.spaces(&user.home).await?;
    let pending = super::binding::pending(db, user, site).await?;
    Ok(Json(
        json!({"endpoint":site.map(|s|&s.0.resource),"home":user.home,"spaces":spaces,"links":links,"pending":pending}),
    ))
}

pub(crate) async fn connections(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    site: Option<Extension<Site>>,
    headers: HeaderMap,
) -> Api<Json<Value>> {
    if user.home != user.access.workspace {
        return Err(Failure::missing());
    }
    let active = site.as_deref().filter(|s| s.valid(&headers, false));
    Ok(view(&db, &user, active).await?)
}

pub(super) async fn audit(
    tx: &mut sqlx::SqliteConnection,
    actor: &str,
    workspace: &str,
    id: &str,
    action: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO ai_log(home,action,subject,status)
        SELECT workspace,?,(SELECT username FROM accounts WHERE workspace=?)||' · '||?,'ok'
        FROM accounts WHERE workspace IN (?,?)",
    )
    .bind(action)
    .bind(actor)
    .bind(&id[..12])
    .bind(actor)
    .bind(workspace)
    .execute(tx)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    id: String,
    revision: i64,
    workspace: Option<String>,
    scope: Option<Scope>,
    revoke: bool,
}

async fn apply(
    db: &Store,
    user: &Principal,
    site: Option<&Site>,
    session: &str,
    q: &Change,
) -> anyhow::Result<()> {
    let _guard = db.write_guard()?;
    let mut tx = db.auth.begin_with("BEGIN IMMEDIATE").await?;
    let existing:Option<(String,String,String)>=sqlx::query_as(
        "SELECT g.home,g.workspace,c.origin FROM mcp_grants g JOIN mcp_clients c ON c.id=g.client
        WHERE g.id=? AND g.revision=? AND g.code IS NULL AND (g.home=? OR g.workspace=?)
        AND EXISTS(SELECT 1 FROM sessions WHERE digest=? AND home=? AND active=home AND expires>unixepoch())")
        .bind(&q.id).bind(q.revision).bind(&user.home).bind(&user.home).bind(digest(session)).bind(&user.home)
        .fetch_optional(&mut *tx).await?;
    let (home, old, origin) =
        existing.ok_or_else(|| anyhow::anyhow!("连接已变化，请刷新后重试"))?;
    if q.revoke {
        sqlx::query("DELETE FROM mcp_grants WHERE id=?")
            .bind(&q.id)
            .execute(&mut *tx)
            .await?;
        audit(&mut tx, &home, &old, &q.id, "remote_revoke").await?;
    } else {
        anyhow::ensure!(
            home == user.home && site.is_some_and(|s| s.0.origin == origin),
            "只能管理自己在此部署的连接"
        );
        let (Some(space), Some(scope)) = (&q.workspace, q.scope) else {
            anyhow::bail!("请选择工作区和权限")
        };
        let n = sqlx::query(
            "UPDATE mcp_grants SET workspace=?,scope=?,revision=revision+1
            WHERE id=? AND ((home=? AND ? IN ('read','research')) OR (?='read'
            AND EXISTS(SELECT 1 FROM shares WHERE owner=? AND viewer=mcp_grants.home)))",
        )
        .bind(space)
        .bind(scope)
        .bind(&q.id)
        .bind(space)
        .bind(scope)
        .bind(scope)
        .bind(space)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        anyhow::ensure!(n == 1, "共享工作区仅允许查看，且共享关系必须有效");
        audit(&mut tx, &home, space, &q.id, "remote_switch").await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn update(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    headers: HeaderMap,
    site: Option<Extension<Site>>,
    Json(q): Json<Change>,
) -> Api<Json<Value>> {
    if user.home != user.access.workspace || !user.access.can_write() {
        return Err(Failure(StatusCode::FORBIDDEN, "请切换到个人工作区".into()));
    }
    let session =
        super::super::guard::cookie(&headers, "qx_session").ok_or_else(Failure::missing)?;
    if let Some(s) = &site {
        s.browser(&headers)?;
    }
    apply(&db, &user, site.as_deref(), session, &q).await?;
    Ok(view(&db, &user, site.as_deref()).await?)
}
