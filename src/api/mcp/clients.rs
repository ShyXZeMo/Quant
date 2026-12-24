//! Public clients using authorization code + PKCE. Never trust client names,
//! external metadata URLs, logos, or an arbitrary return URL.
use super::{Server, Site, invalid, unavailable};
use crate::{accounts::token, storage::Store};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::Deserialize;
use serde_json::json;

const CALLBACK: &str = "https://chatgpt.com/connector_platform_oauth_redirect";

fn suffix(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
pub(super) fn target(raw: &str) -> Option<&'static str> {
    if raw == CALLBACK
        || raw
            .strip_prefix("https://chatgpt.com/connector/oauth/")
            .is_some_and(suffix)
    {
        return Some("ChatGPT");
    }
    let u = Url::parse(raw).ok()?;
    if u.as_str() != raw
        || u.scheme() != "http"
        || !u.username().is_empty()
        || u.password().is_some()
        || !matches!(u.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
        || !u.port().is_some_and(|port| port >= 1024)
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return None;
    }
    (u.path() == "/callback" || u.path().strip_prefix("/callback/").is_some_and(suffix))
        .then_some("本机客户端")
}

#[derive(Deserialize)]
pub(super) struct Registration {
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    response_types: Option<Vec<String>>,
    grant_types: Option<Vec<String>>,
}
pub(super) async fn register(
    State(s): State<Server>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    Json(input): Json<Registration>,
) -> Response {
    if !s.registration.accept(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let [redirect] = input.redirect_uris.as_slice() else {
        return invalid("invalid_redirect_uri");
    };
    if target(redirect).is_none() || (s.site.local() && redirect.starts_with("https:")) {
        return invalid("invalid_redirect_uri");
    }
    if input
        .token_endpoint_auth_method
        .is_some_and(|v| v != "none")
        || input.response_types.is_some_and(|v| v != ["code"])
        || input.grant_types.is_some_and(|v| {
            !v.iter().any(|x| x == "authorization_code")
                || v.iter()
                    .any(|x| !matches!(x.as_str(), "authorization_code" | "refresh_token"))
        })
    {
        return invalid("invalid_client_metadata");
    }
    let id = token();
    let store = async {
        let _guard = s.db.write_guard()?;
        let mut tx = s.db.auth.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM mcp_grants WHERE code IS NOT NULL AND expires<=unixepoch()")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM mcp_clients WHERE confirmed=0 AND created<unixepoch()-86400
            AND NOT EXISTS(SELECT 1 FROM mcp_grants WHERE client=mcp_clients.id)",
        )
        .execute(&mut *tx)
        .await?;
        let n = sqlx::query(
            "INSERT INTO mcp_clients(id,origin,redirect)
            SELECT ?,?,? WHERE (SELECT count(*) FROM mcp_clients WHERE confirmed=0)<4096",
        )
        .bind(&id)
        .bind(&s.site.0.origin)
        .bind(redirect)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok::<_, anyhow::Error>(n)
    }
    .await;
    match store{
        Err(e)=>unavailable(e),
        Ok(0)=>StatusCode::TOO_MANY_REQUESTS.into_response(),
        Ok(_)=>(StatusCode::CREATED,Json(json!({"client_id":id,"redirect_uris":[redirect],
            "token_endpoint_auth_method":"none","response_types":["code"],"grant_types":["authorization_code","refresh_token"]}))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct Authorization {
    pub client_id: String,
    pub redirect_uri: String,
    response_type: String,
    pub code_challenge: String,
    code_challenge_method: String,
    pub state: Option<String>,
    resource: String,
    scope: Option<String>,
}
impl Authorization {
    pub(super) async fn valid(&self, db: &Store, site: &Site) -> anyhow::Result<bool> {
        if self.response_type != "code"
            || self.code_challenge_method != "S256"
            || self.code_challenge.len() != 43
            || !URL_SAFE_NO_PAD
                .decode(&self.code_challenge)
                .is_ok_and(|v| v.len() == 32)
            || self.resource != site.0.resource
            || self
                .scope
                .as_deref()
                .is_some_and(|v| !v.split_whitespace().all(|s| s == "quant"))
            || self
                .state
                .as_ref()
                .is_some_and(|v| v.len() > 2048 || v.chars().any(char::is_control))
            || target(&self.redirect_uri).is_none()
        {
            return Ok(false);
        }
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM mcp_clients WHERE id=? AND origin=? AND redirect=?)",
        )
        .bind(&self.client_id)
        .bind(&site.0.origin)
        .bind(&self.redirect_uri)
        .fetch_one(&db.auth)
        .await?)
    }
}
pub(super) async fn authorize(
    State(s): State<Server>,
    Query(input): Query<Authorization>,
) -> Response {
    match input.valid(&s.db, &s.site).await {
        Err(e) => unavailable(e),
        Ok(false) => invalid("invalid_request"),
        Ok(true) => {
            let name = target(&input.redirect_uri).expect("validated redirect");
            Html(
                include_str!("../../../web/connect/index.html")
                    .replace("__QX_CLIENT__", name)
                    .replace("__QX_VERSION__", crate::VERSION),
            )
            .into_response()
        }
    }
}
