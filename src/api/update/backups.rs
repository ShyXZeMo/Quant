//! Managed upgrades publish verified snapshots in a dedicated private directory.
//! The client selects a release and an opaque id, never a file path.
use super::{Api, Failure, Principal, Updates, version};
use crate::storage::backup::archive::{self, Archive};
use anyhow::{Result, ensure};
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{ConnectInfo, Path},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use std::{fs, io, net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::io::{ReaderStream, SyncIoBridge};

pub(super) struct Downloads {
    root: PathBuf,
    transfer: Arc<Mutex<()>>,
}

#[derive(Serialize)]
pub(in crate::api) struct Item {
    id: String,
    target: String,
    created: i64,
    bytes: u64,
}

fn target(id: &str) -> Option<&str> {
    let (tag, suffix) = id.rsplit_once('-')?;
    version(tag).ok()?;
    (suffix.len() == 32
        && suffix
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then_some(tag)
}

fn directory(root: &std::path::Path) -> Result<()> {
    ensure!(
        root.is_absolute() && root.symlink_metadata()?.is_dir() && root.canonicalize()? == root,
        "升级备份目录无效"
    );
    Ok(())
}

impl Downloads {
    pub(super) fn configured() -> Option<Self> {
        let root = PathBuf::from(std::env::var_os("QUANTXZEMO_UPDATE_BACKUPS")?);
        if directory(&root).is_err() {
            eprintln!("升级备份目录不可用，已关闭下载");
            return None;
        }
        Some(Self {
            root,
            transfer: Arc::default(),
        })
    }

    pub(super) fn reserve(&self) -> Api<OwnedMutexGuard<()>> {
        self.transfer.clone().try_lock_owned().map_err(|_| {
            Failure(
                StatusCode::CONFLICT,
                "备份下载正在进行，结束后请重试".into(),
            )
        })
    }
}

fn access<'a>(
    ctl: &'a Updates,
    peer: SocketAddr,
    user: &Principal,
    h: &HeaderMap,
    post: bool,
) -> Api<&'a Downloads> {
    ctl.backups
        .as_ref()
        .filter(|_| {
            h.get("x-quantxzemo").is_some_and(|v| v == "1")
                && ctl
                    .manager
                    .as_ref()
                    .is_some_and(|m| m.allows(peer, user, h, post))
        })
        .ok_or_else(|| {
            Failure(
                StatusCode::FORBIDDEN,
                "仅已启用下载的站点管理员可在个人工作区读取备份".into(),
            )
        })
}

fn index(root: PathBuf) -> Result<Vec<Item>> {
    directory(&root)?;
    let mut items = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix("before-")) else {
            continue;
        };
        let Some(tag) = target(id) else { continue };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        match archive::summary(&entry.path()) {
            Ok(info) => items.push(Item {
                id: id.to_owned(),
                target: tag.to_owned(),
                created: info.created,
                bytes: info.bytes,
            }),
            Err(e) => eprintln!("跳过无效升级备份 {id} {e:#}"),
        }
    }
    items.sort_unstable_by_key(|b| std::cmp::Reverse(b.created));
    Ok(items)
}

pub(in crate::api) async fn list(
    Extension(user): Extension<Principal>,
    Extension(ctl): Extension<Arc<Updates>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Api<Json<Vec<Item>>> {
    let root = access(&ctl, peer, &user, &headers, false)?.root.clone();
    tokio::task::spawn_blocking(move || index(root))
        .await
        .ok()
        .and_then(Result::ok)
        .map(Json)
        .ok_or_else(|| {
            Failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "暂时无法读取升级备份".into(),
            )
        })
}

// A slow or disconnected browser cannot accumulate an unbounded ZIP in
// memory. Propagate producer errors as a failed response, not a short ZIP.
fn body(archive: Archive, guard: OwnedMutexGuard<()>) -> Body {
    let (write, read) = tokio::io::duplex(256 * 1024);
    let task = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        archive.write(SyncIoBridge::new(write))
    });
    let end = stream::once(async move {
        match task.await {
            Ok(Ok(())) => Ok(Bytes::new()),
            _ => Err(io::Error::other("备份传输中断")),
        }
    });
    Body::from_stream(ReaderStream::new(read).chain(end))
}

pub(in crate::api) async fn download(
    Extension(user): Extension<Principal>,
    Extension(ctl): Extension<Arc<Updates>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api<Response> {
    let downloads = access(&ctl, peer, &user, &headers, true)?;
    target(&id).ok_or_else(Failure::missing)?;
    let guard = downloads.reserve()?;
    if let Some(manager) = &ctl.manager
        && manager.status().await.is_ok_and(|r| r.phase.active())
    {
        return Err(Failure(
            StatusCode::CONFLICT,
            "站点正在升级，恢复后再下载".into(),
        ));
    }
    let root = downloads.root.clone();
    let source = root.join(format!("before-{id}"));
    let (archive, guard) = tokio::task::spawn_blocking(move || -> Result<_> {
        directory(&root)?;
        let archive = tokio::runtime::Handle::current().block_on(Archive::verified(source))?;
        Ok((archive, guard))
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or_else(|| {
        Failure(
            StatusCode::CONFLICT,
            "备份不存在或校验未通过，请刷新后重试".into(),
        )
    })?;
    eprintln!("管理员 {} 请求下载升级备份 {id}", user.home);
    let disposition = format!("attachment; filename=\"QuantXZeMo-before-{id}.zip\"");
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (header::CONTENT_DISPOSITION, &disposition),
            (
                header::HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ],
        body(archive, guard),
    )
        .into_response())
}

#[cfg(test)]
mod tests;
