//! An explicitly configured HTTPS deployment owns exactly one MCP resource.
//! Never infer the issuer or a callback destination from forwarded headers.
mod binding;
mod clients;
mod credentials;
mod manage;

pub(super) use binding::binding;
pub(super) use credentials::consent;
pub(super) use manage::{connections, update};

use super::{Api, Failure};
use crate::{agent::remote, storage::Store};
use anyhow::{Context as _, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use reqwest::Url;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tower_http::set_header::SetResponseHeaderLayer;

#[derive(Clone)]
pub(crate) struct Site(Arc<Address>);
struct Address {
    origin: String,
    host: String,
    resource: String,
}
impl Site {
    pub(super) fn configured(addr: SocketAddr, desktop: bool) -> Result<Option<Self>> {
        let value = match std::env::var("QUANTXZEMO_MCP_ORIGIN") {
            Ok(v) => v,
            Err(std::env::VarError::NotPresent) if desktop && addr.ip().is_loopback() => {
                "local".into()
            }
            Err(std::env::VarError::NotPresent) => String::new(),
            Err(_) => anyhow::bail!("QUANTXZEMO_MCP_ORIGIN 无效"),
        };
        Self::resolve(addr, &value)
    }
    fn resolve(addr: SocketAddr, value: &str) -> Result<Option<Self>> {
        match value {
            "" | "off" => Ok(None),
            "local" => {
                ensure!(
                    addr.ip().is_loopback() && addr.port() != 0,
                    "本机 MCP 仅支持回环监听地址"
                );
                let origin = format!("http://{addr}");
                Ok(Some(Self(Arc::new(Address {
                    resource: format!("{origin}/mcp"),
                    origin,
                    host: addr.to_string(),
                }))))
            }
            _ => Self::parse(value).map(Some),
        }
    }
    pub(super) fn local(&self) -> bool {
        self.0.origin.starts_with("http://")
    }
    pub(super) fn parse(raw: &str) -> Result<Self> {
        let url = Url::parse(raw).context("请设置完整的 QUANTXZEMO_MCP_ORIGIN")?;
        let origin = url.origin().ascii_serialization();
        ensure!(
            url.scheme() == "https"
                && url.has_host()
                && url.port() != Some(0)
                && url.host_str().is_some_and(|host| host.len() <= 253
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)))
                && (raw == origin || raw == format!("{origin}/")),
            "QUANTXZEMO_MCP_ORIGIN 仅接受规范 HTTPS 域名和可选端口，例如 https://quant.example.com"
        );
        let host = origin[8..].to_owned();
        let resource = format!("{origin}/mcp");
        Ok(Self(Arc::new(Address {
            origin,
            host,
            resource,
        })))
    }
    #[cfg(target_os = "linux")]
    pub(super) fn origin(&self) -> &str {
        &self.0.origin
    }
    #[cfg(target_os = "linux")]
    pub(super) fn authority(&self) -> &str {
        &self.0.host
    }
    pub(super) fn valid(&self, h: &HeaderMap, require_origin: bool) -> bool {
        let single = |key| h.get_all(key).iter().count() == 1;
        single(header::HOST)
            && h[header::HOST]
                .as_bytes()
                .eq_ignore_ascii_case(self.0.host.as_bytes())
            && ((!require_origin && !h.contains_key(header::ORIGIN))
                || (single(header::ORIGIN) && h[header::ORIGIN] == self.0.origin))
    }
    fn browser(&self, h: &HeaderMap) -> Api<()> {
        if self.valid(h, true) {
            Ok(())
        } else {
            Err(Failure(
                StatusCode::FORBIDDEN,
                "请在当前插件对应的工作台操作".into(),
            ))
        }
    }
}

#[derive(Clone)]
struct Server {
    site: Site,
    db: Store,
    registration: super::guard::Throttle,
}

pub(super) fn routes(db: Store, site: Site) -> Router {
    let state = Server {
        site: site.clone(),
        db: db.clone(),
        registration: super::guard::Throttle::default(),
    };
    let endpoint = remote::service(db, &site.0.origin, &site.0.host)
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));
    Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-authorization-server", get(discovery))
        .route("/oauth/register", post(clients::register))
        .route("/oauth/authorize", get(clients::authorize))
        .route("/oauth/token", post(credentials::exchange))
        .route("/oauth/bind", post(binding::redeem))
        .route("/oauth/revoke", post(credentials::revoke))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(state)
        .merge(endpoint)
        .layer(middleware::from_fn_with_state(site, origin_check))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
}

async fn origin_check(State(site): State<Site>, req: Request, next: Next) -> Response {
    if !site.valid(req.headers(), false)
        || (site.local()
            && !req
                .extensions()
                .get::<axum::extract::ConnectInfo<SocketAddr>>()
                .is_some_and(|p| p.0.ip().is_loopback()))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

async fn resource(State(s): State<Server>) -> Json<Value> {
    Json(
        json!({"resource":s.site.0.resource,"resource_name":"QuantXZeMo",
        "authorization_servers":[s.site.0.origin],"bearer_methods_supported":["header"],
        "scopes_supported":["quant"]}),
    )
}
async fn discovery(State(s): State<Server>) -> Json<Value> {
    let base = &s.site.0.origin;
    Json(
        json!({"issuer":base,"authorization_response_iss_parameter_supported":true,
        "authorization_endpoint":format!("{base}/oauth/authorize"),
        "token_endpoint":format!("{base}/oauth/token"),
        "quantxzemo_binding_endpoint":format!("{base}/oauth/bind"),
        "registration_endpoint":format!("{base}/oauth/register"),
        "revocation_endpoint":format!("{base}/oauth/revoke"),
        "response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],
        "token_endpoint_auth_methods_supported":["none"],"revocation_endpoint_auth_methods_supported":["none"],
        "code_challenge_methods_supported":["S256"],"scopes_supported":["quant"]}),
    )
}

async fn authenticate(State(s): State<Server>, mut req: Request, next: Next) -> Api<Response> {
    let headers = req.headers();
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(kind, _)| kind.eq_ignore_ascii_case("Bearer"))
        .filter(|_| headers.get_all(header::AUTHORIZATION).iter().count() == 1)
        .map(|(_, raw)| raw)
        .unwrap_or_default();
    let Some(verified) = remote::identify(&s.db, &s.site.0.origin, raw).await? else {
        let error = if raw.is_empty() {
            ""
        } else {
            r#", error="invalid_token""#
        };
        let challenge = format!(
            r#"Bearer resource_metadata="{}/.well-known/oauth-protected-resource/mcp", scope="quant"{error}"#,
            s.site.0.origin
        );
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
            Json(json!({"error":"unauthorized"})),
        )
            .into_response());
    };
    req.headers_mut().remove(header::AUTHORIZATION);
    req.headers_mut().remove(header::COOKIE);
    req.extensions_mut().insert(verified);
    Ok(next.run(req).await)
}

fn oauth_error(status: StatusCode, code: &'static str) -> Response {
    (status, Json(json!({"error":code}))).into_response()
}
fn invalid(code: &'static str) -> Response {
    oauth_error(StatusCode::BAD_REQUEST, code)
}
fn unavailable(e: impl std::fmt::Display) -> Response {
    eprintln!("授权存储暂不可用 {e}");
    oauth_error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plain_http_requires_a_real_loopback_listener() -> Result<()> {
        let bind = "0.0.0.0:8787".parse()?;
        assert!(Site::resolve(bind, "local").is_err());
        assert!(Site::resolve(bind, "off")?.is_none());
        assert!(Site::resolve(bind, "")?.is_none());
        let local = Site::resolve("127.0.0.1:9876".parse()?, "local")?.unwrap();
        assert_eq!(local.0.resource, "http://127.0.0.1:9876/mcp");
        assert!(local.local());
        Ok(())
    }
    #[test]
    fn deployment_has_one_canonical_origin() -> Result<()> {
        for invalid in [
            "http://example.test",
            "https://example.test/mcp",
            "https://*.example.test",
            "https://me:secret@example.test",
            "https://example.test#fragment",
            "https://example.test?x=1",
            "https://example.test:0",
            "https://example.test;bad",
            "https://example.test\n",
        ] {
            assert!(Site::parse(invalid).is_err(), "{invalid}");
        }
        let site = Site::parse("https://example.test:8443/")?;
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("example.test:8443"));
        assert!(site.valid(&h, false));
        assert!(!site.valid(&h, true));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test:8443"),
        );
        assert!(site.valid(&h, true));
        h.append(
            header::ORIGIN,
            HeaderValue::from_static("https://elsewhere.test"),
        );
        assert!(!site.valid(&h, true));
        Ok(())
    }
}
