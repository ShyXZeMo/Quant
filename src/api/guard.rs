//! Single-origin cookie boundary. Browser writes require a non-simple request.
//! No cross-origin preflight or forwarded client IP is trusted.
use super::{Api, Failure};
use crate::storage::Store;
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, Method, StatusCode, Uri, header},
    middleware::Next,
    response::Response,
};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn value(headers: &HeaderMap, key: HeaderName) -> Option<&str> {
    headers.get(key)?.to_str().ok()
}

pub(super) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

pub(super) fn set_cookie(headers: &HeaderMap, value: &str, life: i64) -> String {
    let secure = value_for_origin(headers).is_some_and(|u| u.scheme_str() == Some("https"))
        || std::env::var("QUANTXZEMO_SECURE_COOKIE").is_ok_and(|v| v == "1");
    let flag = if secure { "; Secure" } else { "" };
    format!("qx_session={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={life}{flag}")
}

fn value_for_origin(headers: &HeaderMap) -> Option<Uri> {
    value(headers, header::ORIGIN)?.parse::<Uri>().ok()
}

fn same_origin(headers: &HeaderMap) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin" && v != "none")
    {
        return false;
    }
    if !headers.contains_key(header::ORIGIN) {
        return true;
    }
    let Some(uri) = value_for_origin(headers) else {
        return false;
    };
    matches!(uri.scheme_str(), Some("http" | "https"))
        && uri
            .authority()
            .is_some_and(|a| Some(a.as_str()) == value(headers, header::HOST))
}

#[derive(Clone, Default)]
pub(super) struct Throttle(Arc<Mutex<HashMap<IpAddr, (Instant, u32)>>>);

impl Throttle {
    pub(super) fn accept(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut attempts = self.0.lock().unwrap_or_else(|e| e.into_inner());
        attempts.retain(|_, (ts, _)| now.duration_since(*ts) < Duration::from_secs(60));
        if attempts.len() >= 4096 && !attempts.contains_key(&ip) {
            return false;
        }
        let (_, n) = attempts.entry(ip).or_insert((now, 0));
        *n = n.saturating_add(1);
        *n <= 20
    }
}

fn writes(request: &Request) -> bool {
    !matches!(*request.method(), Method::GET | Method::HEAD)
}

pub(super) async fn protect(
    State(throttle): State<Throttle>,
    request: Request,
    next: Next,
) -> Api<Response> {
    if writes(&request) {
        let h = request.headers();
        if !same_origin(h) || !h.get("x-quantxzemo").is_some_and(|v| v == "1") {
            return Err(Failure(
                StatusCode::FORBIDDEN,
                "请从当前工作台提交请求".into(),
            ));
        }
        if matches!(
            request.uri().path().trim_start_matches("/api"),
            "/auth/login" | "/auth/register" | "/auth/password"
        ) {
            let ip = request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |peer| peer.0.ip());
            if !throttle.accept(ip) {
                return Err(Failure(
                    StatusCode::TOO_MANY_REQUESTS,
                    "尝试过于频繁，请一分钟后再试".into(),
                ));
            }
        }
    }
    Ok(next.run(request).await)
}

pub(super) async fn authorize(
    State(store): State<Store>,
    mut request: Request,
    next: Next,
) -> Api<Response> {
    let h = request.headers();
    let raw = cookie(h, "qx_session").unwrap_or_default();
    let Some(user) = store.session(raw).await? else {
        return Err(Failure(StatusCode::UNAUTHORIZED, "请登录工作台".into()));
    };
    // All tabs share cookies. A previous tab may still have another account's draft open.
    if h.get("x-quant-workspace")
        .is_some_and(|v| v != user.access.workspace.as_str())
    {
        return Err(Failure(
            StatusCode::UNAUTHORIZED,
            "登录账号或工作区已切换，请刷新页面".into(),
        ));
    }
    if !user.access.can_write()
        && writes(&request)
        && !matches!(
            request.uri().path().trim_start_matches("/api"),
            "/check-job"
                | "/validate"
                | "/import"
                | "/preview"
                | "/desk/indicator-series"
                | "/desk/profiles/compile"
                | "/desk/profiles/source"
                | "/desk/terminal/signals"
                | "/desk/terminal/candidates"
                | "/desk/backtest"
                | "/desk/range"
                | "/mcp/consent"
                | "/auth/logout"
                | "/auth/spaces"
                | "/auth/password"
        )
    {
        return Err(Failure(StatusCode::FORBIDDEN, "此工作区为只读".into()));
    }
    request.extensions_mut().insert(user.access.clone());
    request.extensions_mut().insert(user);
    if matches!(
        request.uri().path().trim_start_matches("/api"),
        "/desk/terminal/candles"
            | "/desk/terminal/overview"
            | "/desk/terminal/live"
            | "/desk/terminal/preview"
            | "/desk/terminal/signals"
            | "/desk/terminal/candidates"
            | "/desk/overview"
            | "/desk/indicator-series"
            | "/desk/event-study"
            | "/desk/range"
    ) {
        let routes = crate::workbench::feeds::Plan::chart(&store).await?;
        return Ok(routes.scope(next.run(request)).await);
    }
    Ok(next.run(request).await)
}
