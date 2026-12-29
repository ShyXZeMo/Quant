//! All product endpoints share one authentication boundary. Static files are public.
mod assets;
mod auth;
mod desk;
mod execution;
mod feeds;
mod guard;
mod jobs;
mod market;
mod mcp;
mod system;
mod update;
mod upgrade;

use crate::storage::Store;
use axum::{
    Extension, Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::json;
use std::path::PathBuf;
use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};

type Api<T> = std::result::Result<T, Failure>;

pub struct Failure(StatusCode, String);
impl Failure {
    fn missing() -> Self {
        Self(StatusCode::NOT_FOUND, "资源不存在".into())
    }
    fn conflict() -> Self {
        Self(
            StatusCode::CONFLICT,
            "记录已更新或任务已结束，请刷新后重试".into(),
        )
    }
}
impl From<sqlx::Error> for Failure {
    fn from(e: sqlx::Error) -> Self {
        Self::from(anyhow::Error::from(e))
    }
}
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        if let Some(limit) = e.downcast_ref::<crate::market::collector::Throttled>() {
            return Self(StatusCode::TOO_MANY_REQUESTS, limit.to_string());
        }
        if e.is::<sqlx::Error>() || e.is::<std::io::Error>() {
            eprintln!("内部存储错误 {e:#}");
            return Self(StatusCode::INTERNAL_SERVER_ERROR, "存储暂不可用".into());
        }
        Self(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}"))
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}

pub fn router(store: Store, web: PathBuf) -> Router {
    build_router(store, web, upgrade::Upgrade::default())
}

fn build_router(store: Store, web: PathBuf, upgrade: upgrade::Upgrade) -> Router {
    configured_router(store, web, upgrade, None)
}

fn configured_router(
    store: Store,
    web: PathBuf,
    upgrade: upgrade::Upgrade,
    site: Option<mcp::Site>,
) -> Router {
    let private = Router::new()
        .route("/desk/remote", get(mcp::connections).post(mcp::update))
        .route(
            "/desk/binding",
            post(mcp::binding).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/mcp/consent",
            post(mcp::consent).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .nest("/desk", desk::routes())
        .route("/execution", get(execution::list).post(execution::replay))
        .route("/software", get(update::status).post(update::perform))
        .route(
            "/market-sources",
            get(feeds::read)
                .put(feeds::save)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/market-sources/test",
            post(feeds::test).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/market-sources/group",
            post(feeds::group).layer(DefaultBodyLimit::max(2048)),
        )
        .route("/software/backups", get(update::backups::list))
        .route("/software/backups/{id}", post(update::backups::download))
        .route(
            "/software/backups/{id}/confirm",
            post(update::backups::confirm),
        )
        .route("/templates", get(system::templates))
        .route("/validate", post(assets::validate))
        .route("/import", post(assets::import))
        .route("/preview", post(assets::preview))
        .route("/assets", get(assets::list))
        .route(
            "/assets/{kind}/{id}",
            get(assets::read).put(assets::put).delete(assets::discard),
        )
        .route("/assets/{kind}/{id}/versions", get(assets::history))
        .route("/check-job", post(jobs::check))
        .route("/scans", post(jobs::scan))
        .route("/jobs", get(jobs::list).post(jobs::create))
        .route("/jobs/{id}", get(jobs::read).delete(jobs::cancel))
        .route("/jobs/{id}/basis", get(jobs::basis))
        .route("/jobs/{id}/files/{file}", get(jobs::file))
        .route("/events", get(market::events))
        .route("/market", get(market::list).post(market::upload))
        .route("/market/{id}", get(market::series))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .merge(auth::private())
        .route_layer(middleware::from_fn_with_state(
            store.clone(),
            guard::authorize,
        ));
    let api = private
        .merge(auth::public())
        .layer(middleware::from_fn_with_state(
            guard::Throttle::default(),
            guard::protect,
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .with_state(store.clone());
    let root = match site {
        Some(site) => Router::new()
            .merge(mcp::routes(store, site.clone()))
            .nest("/api", api.layer(Extension(site))),
        None => Router::new().nest("/api", api),
    };
    root
        .route("/health",get(||async{Json(json!({"ok":true,"version":crate::VERSION}))}))
        .route("/upgrade/{id}",get(upgrade::enter))
        .route("/invite",get(||async{axum::response::Redirect::to("/#register")}))
        .layer(Extension(crate::accounts::invitations::Registration::configured()))
        .layer(Extension(upgrade))
        .fallback_service(ServeDir::new(web).append_index_html_on_directories(true))
        // A desktop upgrade keeps the same localhost origin. Revalidate public
        // resources on the next visit, without weakening no-store for the API.
        .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL,HeaderValue::from_static("no-cache")))
        .layer(SetResponseHeaderLayer::if_not_present(header::X_CONTENT_TYPE_OPTIONS,HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::if_not_present(header::REFERRER_POLICY,HeaderValue::from_static("no-referrer")))
        .layer(SetResponseHeaderLayer::if_not_present(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static(
            "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'")))
}

pub use system::serve;
#[cfg(target_os = "linux")]
pub use update::deploy::Deploy;
