//! Browser updates are limited to the personal workspace of the first local
//! account. Managed services expose the release information but never restart.
mod install;
mod manifest;
use super::{Api, Failure};
use crate::{accounts::Principal, storage::Store};
use anyhow::{Result, ensure};
use axum::{
    Extension, Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use install::Installation;
use manifest::{Verified, version};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, mpsc};

pub(super) struct Updates {
    local: bool,
    app: Installation,
    cache: Mutex<Option<Verified>>,
    restart: mpsc::Sender<install::Restart>,
}
impl Updates {
    pub fn new(web: PathBuf, local: bool) -> Result<(Arc<Self>, mpsc::Receiver<install::Restart>)> {
        let exe = std::fs::canonicalize(std::env::current_exe()?)?;
        let (restart, receive) = mpsc::channel(1);
        Ok((
            Arc::new(Self {
                app: Installation { web, exe },
                local,
                cache: Mutex::new(None),
                restart,
            }),
            receive,
        ))
    }
    async fn allowed(
        &self,
        db: &Store,
        peer: SocketAddr,
        user: &Principal,
        headers: &HeaderMap,
    ) -> Result<bool> {
        if !self.local
            || !peer.ip().is_loopback()
            || !headers
                .get("host")
                .and_then(|h| h.to_str().ok())
                .and_then(|h| h.parse::<axum::http::uri::Authority>().ok())
                .is_some_and(|a| matches!(a.host(), "localhost" | "127.0.0.1" | "[::1]"))
            || !self.app.portable()
            || user.access.workspace != user.home
            || !user.access.can_write()
            || [
                "forwarded",
                "x-forwarded-for",
                "x-forwarded-host",
                "x-real-ip",
            ]
            .iter()
            .any(|k| headers.contains_key(*k))
        {
            return Ok(false);
        }
        let first:bool=sqlx::query_scalar("SELECT count(*)=1 AND max(workspace)=? FROM accounts WHERE created=(SELECT min(created) FROM accounts)")
            .bind(&user.home).fetch_one(&db.auth).await?;
        Ok(first)
    }
    fn describe(&self, release: Option<&Verified>, can_install: bool) -> Result<Json<Value>> {
        let current = manifest::installed(&self.app.web);
        let mut data = json!({"version":current,"engine":crate::VERSION,"installable":can_install,
            "platform":std::env::consts::OS,"available":false});
        if let Some(verified) = release {
            let r = &verified.info;
            let core = version(&r.engine)? > version(crate::VERSION)?;
            let newer = version(&r.version)? > version(&current)?
                && version(&r.engine)? >= version(crate::VERSION)?;
            data["latest"] = json!({"version":r.version,"notes":r.notes,"restart":core,"checked":verified.checked_at});
            data["available"] = json!(newer);
            data["installable"] = json!(can_install && (!core || r.native().is_ok()));
        }
        Ok(Json(data))
    }
}
pub(super) async fn status(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Extension(ctl): Extension<Arc<Updates>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Api<Json<Value>> {
    let allowed = ctl.allowed(&db, peer, &user, &headers).await?;
    let release = ctl.cache.try_lock().ok();
    let mut data = ctl.describe(release.as_deref().and_then(Option::as_ref), allowed)?;
    data["busy"] = json!(release.is_none());
    Ok(data)
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Action {
    Check,
    Install { version: String },
}
pub(super) async fn perform(
    State(db): State<Store>,
    Extension(user): Extension<Principal>,
    Extension(ctl): Extension<Arc<Updates>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(action): Json<Action>,
) -> Api<Json<Value>> {
    let allowed = ctl.allowed(&db, peer, &user, &headers).await?;
    if matches!(action, Action::Install { .. }) && !allowed {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "仅本机便携版的首个账号可在个人工作区安装更新".into(),
        ));
    }
    let mut cache = ctl
        .cache
        .try_lock()
        .map_err(|_| Failure(StatusCode::CONFLICT, "正在检查或安装更新".into()))?;
    let age = cache
        .as_ref()
        .map_or(i64::MAX, |r| chrono::Utc::now().timestamp() - r.checked_at);
    if matches!(action, Action::Check) {
        if !(0..30).contains(&age) {
            *cache = Some(manifest::latest().await?);
        }
        return Ok(ctl.describe(cache.as_ref(), allowed)?);
    }
    let Action::Install { version: requested } = action else {
        unreachable!()
    };
    let release = cache
        .as_ref()
        .filter(|r| r.info.version == requested && (0..900).contains(&age))
        .ok_or_else(|| {
            Failure(
                StatusCode::CONFLICT,
                "版本信息已变化，请重新检查更新".into(),
            )
        })?;
    validate_target(release, &manifest::installed(&ctl.app.web))?;
    let core = release.info.engine != crate::VERSION;
    let restart = ctl.app.install(&db, release, core).await?;
    if let Some(job) = restart {
        ctl.restart.try_send(job).map_err(|_| {
            Failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "无法切换版本，已取消更新".into(),
            )
        })?;
    }
    Ok(Json(json!({"version":requested,"restart":core})))
}
fn validate_target(release: &Verified, installed: &str) -> Result<()> {
    ensure!(
        version(&release.info.version)? > version(installed)?
            && version(&release.info.engine)? >= version(crate::VERSION)?,
        "当前版本已是最新，不能覆盖或降级"
    );
    Ok(())
}
