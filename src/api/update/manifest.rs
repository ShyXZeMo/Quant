//! The only network inputs to the updater are signed release metadata and
//! content-addressed assets from the project's public GitHub Releases.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const HOST: &str = "https://github.com/ShyXZeMo/Quant/releases";
const PUBLIC: &str = include_str!("../../../config/release-key.pub");
const MAX_META: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asset {
    pub bytes: usize,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub version: String,
    pub engine: String,
    pub notes: String,
    pub web: Asset,
    pub windows: Option<Asset>,
    pub linux: Option<Asset>,
}
pub(super) struct Verified {
    pub info: Release,
    pub envelope: Vec<u8>,
    pub checked_at: i64,
}
pub(super) fn version(s: &str) -> Result<[u32; 3]> {
    let parts: Vec<_> = s.split('.').collect();
    ensure!(parts.len() == 3, "发行版本格式错误");
    let mut out = [0; 3];
    for (idx, v) in parts.iter().enumerate() {
        let n: u32 = v.parse().context("版本号无效")?;
        ensure!(n.to_string() == *v, "版本号无效");
        out[idx] = n;
    }
    Ok(out)
}
impl Release {
    fn parse(raw: &[u8], key: &[u8]) -> Result<Self> {
        ensure!(raw.len() <= MAX_META, "更新清单过大");
        let signed: Envelope = serde_json::from_slice(raw).context("更新清单格式错误")?;
        let bytes = B64.decode(signed.payload)?;
        let sig = B64.decode(signed.signature)?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&bytes, &sig)
            .map_err(|_| anyhow::anyhow!("发行签名无效，未安装更新"))?;
        let data: Self = serde_json::from_slice(&bytes)?;
        ensure!(
            version(&data.version)? >= version(&data.engine)? && data.notes.len() <= 4096,
            "发行清单无效"
        );
        Ok(data)
    }
    pub(super) fn verified(bytes: &[u8]) -> Result<Self> {
        Self::parse(bytes, &B64.decode(PUBLIC.trim())?)
    }
    pub(super) fn native(&self) -> Result<(&'static str, &Asset)> {
        match (std::env::consts::ARCH, std::env::consts::OS) {
            ("x86_64", "windows") => self.windows.as_ref().map(|v| ("windows-x64", v)),
            ("x86_64", "linux") => self.linux.as_ref().map(|v| ("linux-x64", v)),
            _ => None,
        }
        .context("本次发布没有适用的程序更新，请前往发行页")
    }
    pub(super) async fn download(&self, kind: &str, asset: &Asset, cap: usize) -> Result<Vec<u8>> {
        ensure!((1..=cap).contains(&asset.bytes), "更新文件大小超限");
        let tag = if kind == "web" {
            &self.version
        } else {
            &self.engine
        };
        let url = format!("{HOST}/download/v{tag}/QuantXZeMo-{kind}-v{tag}.qx.gz");
        let data = get(&url, asset.bytes).await?;
        ensure!(
            data.len() == asset.bytes && hex::encode(Sha256::digest(&data)) == asset.sha256,
            "更新文件与发行清单不符，已停止安装"
        );
        Ok(data)
    }
}

pub(super) fn installed(web: &Path) -> String {
    let local = std::fs::read(web.join("qx-release.json"))
        .ok()
        .and_then(|v| Release::verified(&v).ok());
    local
        .filter(|r| r.engine == crate::VERSION)
        .map(|r| r.version)
        .unwrap_or_else(|| crate::VERSION.to_owned())
}
pub(super) async fn latest() -> Result<Verified> {
    let url = format!("{HOST}/latest/download/quantxzemo-update.json");
    let envelope = get(&url, MAX_META).await?;
    let info = Release::verified(&envelope)?;
    Ok(Verified {
        info,
        envelope,
        checked_at: chrono::Utc::now().timestamp(),
    })
}
async fn get(url: &str, limit: usize) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let host = attempt.url().host_str();
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && matches!(
                    host,
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent(concat!("QuantXZeMo/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(if limit == MAX_META {
            20
        } else {
            180
        }))
        .build()?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("无法连接 GitHub 发行页，请检查网络后重试"))?;
    ensure!(
        response.status().is_success(),
        "GitHub 更新文件暂不可用（HTTP {}）",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("更新文件下载中断"))?
    {
        ensure!(chunk.len() <= limit - bytes.len(), "更新文件过大");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    #[test]
    fn signed_versions_are_numeric_and_tampering_is_rejected() -> Result<()> {
        assert!(version("0.3.14")? > version("0.3.9")?);
        for v in ["1.0", "0.0.1-dev", "1.03.0", "1.0.0/extra"] {
            assert!(version(v).is_err());
        }
        let seed = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(seed.as_ref()).unwrap();
        let data=br#"{"version":"1.0.1","engine":"1.0.0","notes":"test","web":{"bytes":1,"sha256":"fake"}}"#;
        let signature = B64.encode(key.sign(data).as_ref());
        let raw = serde_json::to_vec(
            &serde_json::json!({"payload":B64.encode(data),"signature":signature}),
        )?;
        assert_eq!(
            Release::parse(&raw, key.public_key().as_ref())?.version,
            "1.0.1"
        );
        assert!(Release::verified(&raw).is_err());
        let bad = serde_json::to_vec(
            &serde_json::json!({"payload":B64.encode(b"tampered"),"signature":signature}),
        )?;
        assert!(Release::parse(&bad, key.public_key().as_ref()).is_err());
        Ok(())
    }
}
