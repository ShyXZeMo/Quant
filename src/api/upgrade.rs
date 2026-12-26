//! Optional one-time handoff for the desktop 0.1 local workspace. A browser
//! visiting the server normally has no way to claim existing project data.
use super::{Api, Failure, guard::cookie};
use crate::storage::Store;
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

// Older builds allowed heuristic caching of the whole workbench on localhost.
const DESKTOP_ENTRY: &str = concat!("/?v=", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Default)]
pub(super) struct Upgrade(Option<Arc<Handoff>>);

struct Handoff {
    entry: String,
    confirmation: String,
    until: Instant,
    used: AtomicBool,
}

async fn eligible(db: &Store) -> anyhow::Result<bool> {
    if !db.root.join("auth/keys.sqlite3").is_file() {
        return Ok(false);
    }
    let local: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id='local')")
            .fetch_one(&db.app)
            .await?;
    let unclaimed: bool =
        sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM accounts WHERE workspace='local')")
            .fetch_one(&db.auth)
            .await?;
    Ok(local && unclaimed)
}

impl Upgrade {
    pub(super) async fn desktop(db: &Store) -> anyhow::Result<Self> {
        if !eligible(db).await? {
            return Ok(Self::default());
        }
        Ok(Self(Some(Arc::new(Handoff {
            entry: Uuid::new_v4().simple().to_string(),
            confirmation: Uuid::new_v4().simple().to_string(),
            until: Instant::now() + Duration::from_secs(600),
            used: AtomicBool::new(false),
        }))))
    }

    pub(super) fn path(&self) -> String {
        self.0
            .as_ref()
            .map_or_else(|| DESKTOP_ENTRY.into(), |h| format!("/upgrade/{}", h.entry))
    }

    pub(super) fn accepts(&self, headers: &HeaderMap) -> bool {
        self.0.as_ref().is_some_and(|h| {
            Instant::now() < h.until && cookie(headers, "qx_upgrade") == Some(&h.confirmation)
        })
    }
}

pub(super) async fn enter(
    Extension(Upgrade(handoff)): Extension<Upgrade>,
    Path(id): Path<String>,
) -> Api<Response> {
    let h = handoff.ok_or_else(Failure::missing)?;
    if Instant::now() >= h.until || h.entry != id || h.used.swap(true, Ordering::AcqRel) {
        return Err(Failure::missing());
    }
    let value = format!(
        "qx_upgrade={}; HttpOnly; SameSite=Strict; Path=/api/auth; Max-Age=600",
        h.confirmation
    );
    Ok((
        [
            (header::SET_COOKIE, value),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        Redirect::to(DESKTOP_ENTRY),
    )
        .into_response())
}

pub(super) async fn options(
    State(db): State<Store>,
    Extension(upgrade): Extension<Upgrade>,
    headers: HeaderMap,
    Extension(registration): Extension<crate::accounts::invitations::Registration>,
) -> Api<Json<Value>> {
    Ok(Json(
        json!({"import_local": upgrade.accepts(&headers) && eligible(&db).await?,
               "invite_required":registration.required(&db).await?}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    async fn register(app: &Router, cookie: &str, name: &str) -> Response {
        app.clone()
            .oneshot(
                Request::post("/api/auth/register")
                    .header("cookie", cookie)
                    .header("x-quantxzemo", "1")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"username":name,"password":"test-password-26","import_local":true})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_the_desktop_handoff_can_claim_local_and_only_once() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Store::open(tmp.path()).await?;
        sqlx::query("INSERT INTO workspaces(id) VALUES('local')")
            .execute(&db.app)
            .await?;
        assert_eq!(Upgrade::desktop(&db).await?.path(), DESKTOP_ENTRY);
        std::fs::write(tmp.path().join("auth/keys.sqlite3"), b"legacy test marker")?;
        db.register(
            "independent",
            "test-password-17".into(),
            false,
            &Default::default(),
            "",
        )
        .await?;
        let handoff = Upgrade::desktop(&db).await?;
        let entry = handoff.path();
        assert!(entry.starts_with("/upgrade/"));
        let app = super::super::build_router(db.clone(), tmp.path().join("web"), handoff);
        let open = || {
            app.clone()
                .oneshot(Request::get(&entry).body(Body::empty()).unwrap())
        };
        let redirect = open().await?;
        assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
        assert_eq!(redirect.headers()[header::LOCATION], DESKTOP_ENTRY);
        assert_eq!(open().await?.status(), StatusCode::NOT_FOUND);
        let header = redirect.headers()[header::SET_COOKIE].to_str()?;
        assert!(header.contains("HttpOnly") && header.contains("SameSite=Strict"));
        let cookie = header.split(';').next().unwrap();
        assert_eq!(
            register(&app, "", "without").await.status(),
            StatusCode::FORBIDDEN
        );
        let success = register(&app, cookie, "desktop").await;
        assert_eq!(success.status(), StatusCode::OK);
        let principal: Value = serde_json::from_slice(&to_bytes(success.into_body(), 4096).await?)?;
        assert_eq!(principal["workspace"], "local");
        assert_eq!(principal["home"], "local");
        assert_eq!(
            register(&app, cookie, "other").await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(Upgrade::desktop(&db).await?.path(), DESKTOP_ENTRY);
        Ok(())
    }
}
