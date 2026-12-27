//! A managed site can opt into a single operation through its parent
//! process. Direct web listeners and ordinary reverse proxies never opt in.
use super::{
    manifest::{Verified, version},
    protocol::{Phase, Report, Request},
};
use crate::{accounts::Principal, api::mcp::Site};
use anyhow::{Context, Result, ensure};
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) struct Manager {
    socket: PathBuf,
    site: Site,
}

impl Manager {
    pub fn configured(addr: SocketAddr, site: Option<&Site>) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("QUANTXZEMO_UPDATE_SOCKET") else {
            return Ok(None);
        };
        let socket = PathBuf::from(path);
        ensure!(
            cfg!(unix)
                && socket.is_absolute()
                && addr.ip().is_loopback()
                && std::env::var("QUANTXZEMO_SECURE_COOKIE").is_ok_and(|v| v == "1"),
            "站点更新需要本机监听、安全 Cookie 及独立的 Unix 管理套接字"
        );
        let site = site
            .filter(|s| !s.local())
            .context("站点更新需要已配置的 HTTPS 站点")?
            .clone();
        Ok(Some(Self { socket, site }))
    }
    pub fn allows(
        &self,
        peer: SocketAddr,
        user: &Principal,
        headers: &HeaderMap,
        write: bool,
    ) -> bool {
        peer.ip().is_loopback()
            && user.admin
            && user.access.can_write()
            && user.home == user.access.workspace
            && self.site.valid(headers, write)
    }

    async fn request(&self, operation: Request) -> Result<Report> {
        let report =
            tokio::time::timeout(Duration::from_secs(3), exchange(&self.socket, operation))
                .await
                .ok()
                .and_then(Result::ok)
                .context("升级管理器未应答，请刷新查看进度")?;
        validate(&report)?;
        Ok(report)
    }
    pub async fn status(&self) -> Result<Report> {
        self.request(Request::Status).await
    }
    pub async fn install(&self, release: &Verified) -> Result<Report> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let request = Request::Install {
            id: id.clone(),
            version: release.info.version.clone(),
            digest: hex::encode(Sha256::digest(&release.envelope)),
        };
        let report = self.request(request).await?;
        ensure!(
            report.id == id && report.version == release.info.version && report.phase.active(),
            "升级请求未受理，请刷新查看当前进度"
        );
        Ok(report)
    }
}

fn validate(r: &Report) -> Result<()> {
    if r.phase == Phase::Idle {
        ensure!(r.id.is_empty() && r.version.is_empty(), "升级状态无效");
    } else {
        ensure!(
            r.id.len() == 32 && r.id.bytes().all(|b| b.is_ascii_hexdigit()),
            "升级编号无效"
        );
        version(&r.version)?;
    }
    Ok(())
}

#[cfg(unix)]
async fn exchange(socket: &Path, request: Request) -> Result<Report> {
    transfer(tokio::net::UnixStream::connect(socket).await?, request).await
}

#[cfg(not(unix))]
async fn exchange(_: &Path, _: Request) -> Result<Report> {
    anyhow::bail!("当前平台不支持站点更新")
}

#[cfg(any(unix, test))]
async fn transfer(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    request: Request,
) -> Result<Report> {
    use super::protocol::LIMIT;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let bytes = serde_json::to_vec(&request)?;
    ensure!(bytes.len() as u64 <= LIMIT, "升级请求过大");
    stream.write_all(&bytes).await?;
    stream.shutdown().await?;
    let mut reply = Vec::new();
    stream.take(LIMIT + 1).read_to_end(&mut reply).await?;
    ensure!(reply.len() as u64 <= LIMIT, "升级回复过大");
    Ok(serde_json::from_slice(&reply)?)
}

#[cfg(test)]
mod tests;
