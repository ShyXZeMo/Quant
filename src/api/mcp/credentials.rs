//! The browser approves one account and one workspace. Only the client with
//! the verifier can redeem the authorization code. Tokens are opaque handles.
use super::{Api, Failure, Server, Site, clients::Authorization, invalid, unavailable};
use crate::{
    accounts::{Principal, digest, token},
    agent::device::Scope,
    storage::Store,
};
use axum::{
    Extension, Form, Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    request: String,
    home: String,
    workspace: String,
    scope: Scope,
    allow: bool,
}

#[derive(sqlx::FromRow)]
pub(super) struct Approval {
    session_hash: String,
    home: String,
    workspace: String,
    scope: Scope,
}

fn bad_request() -> Failure {
    Failure(
        StatusCode::BAD_REQUEST,
        "登录请求无效，请回到插件重新连接".into(),
    )
}

pub(super) async fn request(db: &Store, site: &Site, query: &str) -> Api<Authorization> {
    if !query.starts_with('?') {
        return Err(bad_request());
    }
    let uri: Uri = format!("/oauth/authorize{query}")
        .parse()
        .map_err(|_| bad_request())?;
    let Query(input) = Query::<Authorization>::try_from_uri(&uri).map_err(|_| bad_request())?;
    if !input.valid(db, site).await? {
        return Err(bad_request());
    }
    Ok(input)
}

// Both browser consent and a one-time approval mint the same short-lived
// authorization code. The client still needs its original PKCE verifier.
pub(super) async fn approve(
    tx: &mut sqlx::SqliteConnection,
    site: &Site,
    input: &Authorization,
    approval: Approval,
) -> anyhow::Result<String> {
    let Approval {
        session_hash,
        home,
        workspace,
        scope,
    } = approval;
    let code = token();
    let id = Uuid::new_v4().simple().to_string();
    sqlx::query("DELETE FROM mcp_grants WHERE code IS NOT NULL AND expires<=unixepoch()")
        .execute(&mut *tx)
        .await?;
    let n = sqlx::query(
        "INSERT INTO mcp_grants(id,client,home,workspace,scope,code,challenge,expires)
         SELECT ?,c.id,s.home,?,?,?,?,unixepoch()+120 FROM sessions s JOIN mcp_clients c ON c.id=?
         WHERE s.digest=? AND s.home=? AND s.expires>unixepoch() AND c.origin=? AND c.redirect=?
         AND ((s.home=? AND ? IN ('read','research')) OR (?='read' AND EXISTS
             (SELECT 1 FROM shares WHERE viewer=s.home AND owner=?)))
         AND (SELECT count(*) FROM mcp_grants WHERE home=s.home)<64",
    )
    .bind(&id)
    .bind(&workspace)
    .bind(scope)
    .bind(digest(&code))
    .bind(&input.code_challenge)
    .bind(&input.client_id)
    .bind(session_hash)
    .bind(&home)
    .bind(&site.0.origin)
    .bind(&input.redirect_uri)
    .bind(&workspace)
    .bind(scope)
    .bind(scope)
    .bind(&workspace)
    .execute(tx)
    .await?
    .rows_affected();
    anyhow::ensure!(
        n == 1,
        "请检查登录账号、共享权限或断开闲置连接。仅本人工作区可授权策略研究，每个账号最多 64 条连接。"
    );
    Ok(code)
}

pub(super) fn redirect(
    site: &Site,
    input: Authorization,
    code: Option<String>,
) -> Api<Json<Value>> {
    let mut redirect = Url::parse(&input.redirect_uri).map_err(|_| bad_request())?;
    if let Some(code) = code {
        redirect.query_pairs_mut().append_pair("code", &code);
    } else {
        redirect
            .query_pairs_mut()
            .append_pair("error", "access_denied");
    }
    if let Some(state) = input.state {
        redirect.query_pairs_mut().append_pair("state", &state);
    }
    redirect
        .query_pairs_mut()
        .append_pair("iss", &site.0.origin);
    Ok(Json(json!({"redirect":redirect.as_str()})))
}

pub(crate) async fn consent(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    site: Option<Extension<Site>>,
    headers: HeaderMap,
    Json(q): Json<Decision>,
) -> Api<Json<Value>> {
    let Extension(site) = site.ok_or_else(Failure::missing)?;
    site.browser(&headers)?;
    if q.home != user.home {
        return Err(bad_request());
    }
    let input = request(&db, &site, &q.request).await?;
    if !q.allow {
        return redirect(&site, input, None);
    }
    let session = super::super::guard::cookie(&headers, "qx_session").ok_or_else(bad_request)?;
    let approval = Approval {
        session_hash: digest(session),
        home: user.home,
        workspace: q.workspace,
        scope: q.scope,
    };
    let _guard = db.write_guard()?;
    let mut tx = db.auth.begin_with("BEGIN IMMEDIATE").await?;
    let code = approve(&mut tx, &site, &input, approval).await?;
    tx.commit().await?;
    redirect(&site, input, Some(code))
}

#[derive(Deserialize)]
pub(super) struct Exchange {
    grant_type: String,
    client_id: String,
    redirect_uri: Option<String>,
    resource: Option<String>,
    code_verifier: Option<String>,
    code: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
}

const LIFETIME: i64 = 3600;
fn challenge(verifier: &str) -> Option<String> {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return None;
    }
    Some(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
}

async fn issue(s: &Server, q: Exchange) -> anyhow::Result<Response> {
    if q.resource.as_ref().is_some_and(|r| r != &s.site.0.resource) {
        return Ok(invalid("invalid_target"));
    }
    if q.scope.as_deref().is_some_and(|v| v != "quant") {
        return Ok(invalid("invalid_scope"));
    }
    let access = token();
    let refresh = token();
    let _guard = s.db.write_guard()?;
    let mut tx = s.db.auth.begin_with("BEGIN IMMEDIATE").await?;
    let found: Option<(String, String, String)> = match q.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(redirect), Some(pkce), Some(_)) = (
                q.code,
                q.redirect_uri,
                q.code_verifier.as_deref().and_then(challenge),
                q.resource,
            ) else {
                return Ok(invalid("invalid_request"));
            };
            sqlx::query_as(
                "SELECT g.id,g.home,g.workspace FROM mcp_grants g JOIN mcp_clients c ON c.id=g.client
                WHERE g.code=? AND g.expires>unixepoch() AND g.challenge=? AND c.id=? AND c.origin=? AND c.redirect=?")
                .bind(digest(&code)).bind(pkce).bind(&q.client_id).bind(&s.site.0.origin).bind(redirect)
                .fetch_optional(&mut *tx).await?
        }
        "refresh_token" => {
            let Some(old) = q.refresh_token else {
                return Ok(invalid("invalid_request"));
            };
            let key = digest(&old);
            // A second use of a rotated token invalidates its entire family.
            let replay = sqlx::query(
                "DELETE FROM mcp_grants WHERE id=(SELECT grant_id FROM mcp_rotated WHERE digest=?)
                 AND client IN (SELECT id FROM mcp_clients WHERE id=? AND origin=?)",
            )
            .bind(&key)
            .bind(&q.client_id)
            .bind(&s.site.0.origin)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if replay > 0 {
                tx.commit().await?;
                return Ok(invalid("invalid_grant"));
            }
            let row:Option<(String,String,String)>=sqlx::query_as(
                "SELECT g.id,g.home,g.workspace FROM mcp_grants g JOIN mcp_clients c ON c.id=g.client
                WHERE g.refresh_key=? AND c.id=? AND c.origin=?")
                .bind(&key).bind(&q.client_id).bind(&s.site.0.origin).fetch_optional(&mut *tx).await?;
            if let Some((id, _, _)) = &row {
                sqlx::query("INSERT INTO mcp_rotated(digest,grant_id) VALUES(?,?)")
                    .bind(key)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
            row
        }
        _ => return Ok(invalid("unsupported_grant_type")),
    };
    let Some((id, home, workspace)) = found else {
        return Ok(invalid("invalid_grant"));
    };
    let changed=sqlx::query(
        "UPDATE mcp_grants SET code=NULL,challenge=NULL,access_key=?,refresh_key=?,expires=unixepoch()+?
         WHERE id=? AND (workspace=home OR (scope='read' AND EXISTS
            (SELECT 1 FROM shares WHERE owner=mcp_grants.workspace AND viewer=mcp_grants.home)))")
        .bind(digest(&access)).bind(digest(&refresh)).bind(LIFETIME).bind(&id).execute(&mut *tx).await?.rows_affected();
    if changed == 0 {
        return Ok(invalid("invalid_grant"));
    }
    if q.grant_type == "authorization_code" {
        sqlx::query("UPDATE mcp_clients SET confirmed=1 WHERE id=?")
            .bind(&q.client_id)
            .execute(&mut *tx)
            .await?;
        super::manage::audit(&mut tx, &home, &workspace, &id, "remote_connect").await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"access_token":access,"token_type":"Bearer","expires_in":LIFETIME,"refresh_token":refresh,
        "scope":"quant","resource":s.site.0.resource})).into_response())
}

pub(super) async fn exchange(State(s): State<Server>, Form(q): Form<Exchange>) -> Response {
    issue(&s, q).await.unwrap_or_else(unavailable)
}

#[derive(Deserialize)]
pub(super) struct Revoke {
    token: String,
    client_id: String,
}
pub(super) async fn revoke(State(s): State<Server>, Form(q): Form<Revoke>) -> Response {
    let key = digest(&q.token);
    let result = async {
        let _guard = s.db.write_guard()?;
        let mut tx=s.db.auth.begin_with("BEGIN IMMEDIATE").await?;
        let removed:Option<(String,String,String)>=sqlx::query_as(
            "DELETE FROM mcp_grants WHERE client IN(SELECT id FROM mcp_clients WHERE id=? AND origin=?)
             AND (access_key=? OR refresh_key=? OR id=(SELECT grant_id FROM mcp_disconnect WHERE fingerprint=?))
             RETURNING id,home,workspace",
        ).bind(q.client_id).bind(&s.site.0.origin).bind(&key).bind(&key).bind(&key)
            .fetch_optional(&mut *tx).await?;
        if let Some((id,home,space))=removed {
            super::manage::audit(&mut tx,&home,&space,&id,"remote_revoke").await?;
        }
        tx.commit().await?;
        Ok::<_,anyhow::Error>(StatusCode::OK.into_response())
    }.await;
    result.unwrap_or_else(unavailable)
}
