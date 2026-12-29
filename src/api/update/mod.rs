//! Portable updates remain local-only. A managed site can opt into a
//! narrowly scoped handoff to its own deployment supervisor.
pub(super) mod backups;
#[cfg(target_os = "linux")]
pub mod deploy;
mod install;
mod managed;
mod manifest;
mod protocol;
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
    manager: Option<managed::Manager>,
    backups: Option<backups::Downloads>,
    app: Installation,
    cache: Mutex<Option<Verified>>,
    restart: mpsc::Sender<install::Restart>,
}
impl Updates {
    pub fn new(
        web: PathBuf,
        local: bool,
        addr: SocketAddr,
        site: Option<&super::mcp::Site>,
    ) -> Result<(Arc<Self>, mpsc::Receiver<install::Restart>)> {
        let exe = std::fs::canonicalize(std::env::current_exe()?)?;
        let (restart, receive) = mpsc::channel(1);
        let manager = managed::Manager::configured(addr, site)?;
        let backups = manager
            .as_ref()
            .and_then(|_| backups::Downloads::configured());
        Ok((
            Arc::new(Self {
                app: Installation { web, exe },
                local,
                manager,
                backups,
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
        write: bool,
    ) -> Result<bool> {
        if let Some(manager) = &self.manager {
            return Ok(manager.allows(peer, user, headers, write));
        }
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
    async fn describe(&self, release: Option<&Verified>, can_install: bool) -> Result<Json<Value>> {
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
        if let Some(manager) = &self.manager {
            data["managed"] = json!(true);
            data["administrator"] = json!(can_install);
            if can_install {
                data["backup_download"] = json!(self.backups.is_some());
                data["backup_transfer"] = json!(self.backups.is_some());
                match manager.status().await {
                    Ok(progress) => {
                        if progress.phase.active() {
                            data["installable"] = json!(false);
                        }
                        data["progress"] = json!(progress);
                    }
                    Err(_) => {
                        data["installable"] = json!(false);
                        data["unreachable"] = json!(true);
                    }
                }
            }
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
    let allowed = ctl.allowed(&db, peer, &user, &headers, false).await?;
    let release = ctl.cache.try_lock().ok();
    let mut data = ctl
        .describe(release.as_deref().and_then(Option::as_ref), allowed)
        .await?;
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
    let allowed = ctl.allowed(&db, peer, &user, &headers, true).await?;
    if matches!(action, Action::Install { .. }) && !allowed {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            if ctl.manager.is_some() {
                "请管理员从本站的个人工作区升级"
            } else {
                "仅本机便携版的首个账号可在个人工作区安装更新"
            }
            .into(),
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
        return Ok(ctl.describe(cache.as_ref(), allowed).await?);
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
    if let Some(manager) = &ctl.manager {
        release.info.native()?;
        let _guard = ctl.backups.as_ref().map(|d| d.reserve()).transpose()?;
        install::idle(&db).await?;
        let progress = manager.install(release).await?;
        eprintln!(
            "管理员发起站点升级 {} 至 v{}，操作编号 {}",
            user.home, requested, progress.id
        );
        return Ok(Json(
            json!({"version":requested,"restart":true,"managed":true,"progress":progress}),
        ));
    }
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
