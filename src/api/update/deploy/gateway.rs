//! A deployment exposes only the configured HTTPS origin. Forwarded headers
//! never select an arbitrary upstream or change the public MCP resource.
use crate::api::mcp::Site;
use anyhow::{Result, ensure};
use axum::http::HeaderMap;
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Route {
    pub site: Site,
    pub backend: SocketAddr,
    upstream: Option<String>,
}
impl Route {
    pub fn new(
        origin: &str,
        upstream_host: Option<&str>,
        port: u16,
        backend_port: u16,
    ) -> Result<Self> {
        ensure!(
            port != 0 && backend_port != 0 && port != backend_port,
            "监听端口必须有效，且与内部端口不同"
        );
        let site = Site::parse(origin)?;
        let upstream = upstream_host
            .map(|v| -> Result<_> {
                ensure!(
                    !v.is_empty()
                        && v.len() <= 253
                        && v.split('.').all(|part| !part.is_empty()
                            && part.len() <= 63
                            && !part.starts_with('-')
                            && !part.ends_with('-')
                            && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
                    "代理回源主机须为单个主机名或 IPv4 地址，端口由监听配置提供"
                );
                Ok(format!("{v}:{port}"))
            })
            .transpose()?;
        Ok(Self {
            site,
            backend: ([127, 0, 0, 1], backend_port).into(),
            upstream,
        })
    }
    fn accepts(&self, h: &HeaderMap) -> bool {
        let one = |key: &str| {
            let mut it = h.get_all(key).iter();
            let v = it.next()?.to_str().ok()?;
            it.next().is_none().then_some(v)
        };
        let public = |v: &str| {
            v.eq_ignore_ascii_case(self.site.authority())
                || v.strip_suffix(":443").is_some_and(|s| {
                    !self.site.authority().contains(':')
                        && s.eq_ignore_ascii_case(self.site.authority())
                })
        };
        let Some(host) = one("host") else {
            return false;
        };
        if let Some(allocation) = &self.upstream {
            host.eq_ignore_ascii_case(allocation) && one("x-forwarded-host").is_some_and(public)
        } else {
            public(host)
                && (!h.contains_key("x-forwarded-host")
                    || one("x-forwarded-host").is_some_and(public))
        }
    }
}
#[derive(Clone)]
struct Gateway {
    route: Route,
    client: Client<HttpConnector, Body>,
    accepting: Arc<AtomicBool>,
}
async fn dispatch(State(g): State<Gateway>, mut req: Request) -> Response {
    {
        let h = req.headers();
        if !g.route.accepts(h) {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        }
        let origin = g.route.site.origin();
        let path = req.uri().path();
        let write = !matches!(*req.method(), Method::GET | Method::HEAD);
        if (h.contains_key(header::ORIGIN)
            || write && (path.starts_with("/api/") || path == "/invite"))
            && (h.get_all(header::ORIGIN).iter().count() != 1 || h[header::ORIGIN] != origin)
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        // An external proxy may use HTTP on the internal hop. Keep browser
        // navigations without secure fetch metadata off the credentials page.
        if !write
            && (path.ends_with('/') || path == "/invite" || path.ends_with(".html"))
            && !h.contains_key("sec-fetch-site")
            && h.get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("Mozilla/"))
        {
            let mut response = Redirect::temporary(origin).into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return response;
        }
    }
    let Ok(public_host) = HeaderValue::from_str(g.route.site.authority()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    req.headers_mut().insert(header::HOST, public_host);
    let backend = g.route.backend;
    *req.version_mut() = axum::http::Version::HTTP_11;
    if !g.accepting.load(Ordering::Acquire) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // Strip proxy and hop-by-hop metadata before re-establishing a single
    // trusted host and protocol for the loopback child.
    let h = req.headers_mut();
    for name in [
        "connection",
        "keep-alive",
        "transfer-encoding",
        "proxy-authorization",
        "proxy-connection",
        "upgrade",
        "te",
        "trailer",
        "forwarded",
        "x-real-ip",
        "x-forwarded-port",
        "x-forwarded-host",
        "x-forwarded-for",
    ] {
        h.remove(name);
    }
    h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    let uri = format!(
        "http://{backend}{}",
        req.uri().path_and_query().map_or("/", |pq| pq.as_str())
    );
    let Ok(parsed) = uri.parse() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *req.uri_mut() = parsed;
    let mut res = match g.client.request(req).await {
        Ok(r) => r.map(Body::new),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    };
    res.headers_mut().remove(header::CONNECTION);
    res.headers_mut().remove(header::TRANSFER_ENCODING);
    res.headers_mut().insert(
        "strict-transport-security",
        HeaderValue::from_static("max-age=86400"),
    );
    if res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
    {
        res.headers_mut()
            .insert("x-accel-buffering", HeaderValue::from_static("no"));
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-transform"),
        );
    }
    res
}
pub(super) async fn serve(
    listener: tokio::net::TcpListener,
    accepting: Arc<AtomicBool>,
    route: Route,
) -> Result<()> {
    let state = Gateway {
        route,
        client: Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Duration::from_secs(45))
            .build_http(),
        accepting,
    };
    axum::serve(listener, Router::new().fallback(dispatch).with_state(state)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_and_rewritten_hosts_are_strict() -> Result<()> {
        let p = Route::new("https://desk.example", None, 4000, 8900)?;
        let mut h = HeaderMap::new();
        h.insert("host", "desk.example:443".parse()?);
        assert!(p.accepts(&h));
        let r = Route::new("https://desk.example", Some("pool.example"), 4000, 8900)?;
        assert!(!r.accepts(&h));
        h.insert("host", "pool.example:4000".parse()?);
        assert!(!r.accepts(&h));
        h.insert("x-forwarded-host", "desk.example".parse()?);
        assert!(r.accepts(&h));
        assert!(!p.accepts(&h));
        h.append("x-forwarded-host", "evil.test".parse()?);
        assert!(!r.accepts(&h));
        assert!(Route::new("http://desk.example", None, 4000, 8900).is_err());
        assert!(Route::new("https://desk.example", Some("bad:4000"), 4000, 8900).is_err());
        assert!(Route::new("https://desk.example", None, 4000, 4000).is_err());
        Ok(())
    }
}
