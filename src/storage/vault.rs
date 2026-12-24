//! The database contains an opaque reference, never the credentials.
//! Scope the reference to the installation, workspace and account. Copying
//! a workspace or restoring a backup cannot silently reattach API access.
use crate::{domain::fingerprint, exchange::credentials::Credentials, storage::Store};
use anyhow::{Result, ensure};
use std::path::Path;
use zeroize::Zeroizing;

pub(crate) struct Vault<'a> {
    root: &'a Path,
    id: String,
}

impl<'a> Vault<'a> {
    pub fn new(db: &'a Store, workspace: &str, account: &str, reference: &str) -> Result<Self> {
        ensure!(uuid::Uuid::parse_str(reference).is_ok(), "账户凭据引用无效");
        let root = db.root.as_path();
        let id = fingerprint(&("qx.credentials.v1", root, workspace, account, reference))?;
        Ok(Self { root, id })
    }
    pub fn save(&self, value: &Credentials) -> Result<()> {
        let secret = Zeroizing::new(serde_json::to_vec(value)?);
        native::save(self.root, &self.id, &secret)
    }
    pub fn load(&self) -> Result<Credentials> {
        let bytes = native::load(self.root, &self.id)?;
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("凭据不可用，请重新绑定"))
    }
    pub fn forget(&self) -> Result<()> {
        native::forget(self.root, &self.id)
    }
}

/// Local AI pairing is stored separately from exchange credentials. Its
/// random reference is rotated on every grant, including for the same owner.
pub(crate) struct DeviceKey<'a> {
    root: &'a Path,
    id: String,
}

impl<'a> DeviceKey<'a> {
    pub(crate) fn new(db: &'a Store, reference: &str) -> Result<Self> {
        let root = db.root.as_path();
        let id = fingerprint(&("qx.local-ai.v1", root, reference))?;
        Ok(Self { root, id })
    }
    pub(crate) fn forget(&self) -> Result<()> {
        native::forget(self.root, &self.id)
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use keyring::{Entry, Error};
    fn entry(id: &str) -> Result<Entry> {
        Entry::new("QuantXZeMo", id)
            .map_err(|_| anyhow::anyhow!("无法打开当前 Windows 用户的凭据管理器"))
    }
    pub(super) fn save(_: &Path, id: &str, secret: &[u8]) -> Result<()> {
        entry(id)?
            .set_secret(secret)
            .map_err(|_| anyhow::anyhow!("无法保存到 Windows 凭据管理器"))
    }
    pub(super) fn load(_: &Path, id: &str) -> Result<Zeroizing<Vec<u8>>> {
        entry(id)?
            .get_secret()
            .map(Zeroizing::new)
            .map_err(|_| anyhow::anyhow!("此 Windows 用户缺少该账户的凭据，请重新绑定"))
    }
    pub(super) fn forget(_: &Path, id: &str) -> Result<()> {
        match entry(id)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(_) => anyhow::bail!("无法从 Windows 凭据管理器移除账户凭据"),
        }
    }
}

#[cfg(unix)]
mod native {
    use super::*;
    use ring::{
        aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
        rand::{SecureRandom, SystemRandom},
    };
    use std::{
        fs::{self, OpenOptions},
        io::{ErrorKind, Write},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
        path::PathBuf,
    };
    fn directory(root: &Path) -> Result<PathBuf> {
        let dir = root.join("vault");
        if !dir.try_exists()? {
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
        }
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
            "凭据目录必须仅对当前用户开放"
        );
        Ok(dir)
    }
    fn random<const N: usize>() -> Result<[u8; N]> {
        let mut v = [0; N];
        SystemRandom::new()
            .fill(&mut v)
            .map_err(|_| anyhow::anyhow!("无法生成随机数"))?;
        Ok(v)
    }
    fn write(path: &Path, data: &[u8]) -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
    fn key(root: &Path, create: bool) -> Result<LessSafeKey> {
        // Operators may mount an independent secret file read-only. The
        // default master key lives outside the set selected for backups.
        let external = std::env::var_os("QUANTXZEMO_VAULT_KEY_FILE");
        let path = external
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("auth/venue.key"));
        if create && external.is_none() && !path.try_exists()? {
            let seed = Zeroizing::new(random::<32>()?);
            write(&path, seed.as_slice())?;
        }
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() == 32 && meta.permissions().mode() & 0o077 == 0,
            "凭据主密钥须为仅当前用户可读的 32 字节文件"
        );
        let value = Zeroizing::new(fs::read(path)?);
        Ok(LessSafeKey::new(
            UnboundKey::new(&CHACHA20_POLY1305, &value)
                .map_err(|_| anyhow::anyhow!("本机凭据主密钥不可用"))?,
        ))
    }
    pub(super) fn save(root: &Path, id: &str, secret: &[u8]) -> Result<()> {
        let path = directory(root)?.join(id);
        let nonce = random::<12>()?;
        let mut data = Zeroizing::new(secret.to_vec());
        key(root, true)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(id.as_bytes()),
                &mut *data,
            )
            .map_err(|_| anyhow::anyhow!("无法保存凭据"))?;
        let mut payload = nonce.to_vec();
        payload.extend_from_slice(&data);
        write(&path, &payload)
    }
    pub(super) fn load(root: &Path, id: &str) -> Result<Zeroizing<Vec<u8>>> {
        let path = directory(root)?.join(id);
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && (28..=4096).contains(&meta.len()),
            "凭据文件无效"
        );
        let mut raw = Zeroizing::new(fs::read(path)?);
        ensure!(raw.len() >= 28, "凭据不完整");
        let nonce = Nonce::try_assume_unique_for_key(&raw[..12])
            .map_err(|_| anyhow::anyhow!("凭据文件无效"))?;
        let clear = key(root, false)?
            .open_in_place(nonce, Aad::from(id.as_bytes()), &mut raw[12..])
            .map_err(|_| anyhow::anyhow!("此目录缺少有效凭据，请重新绑定"))?;
        Ok(Zeroizing::new(clear.to_vec()))
    }
    pub(super) fn forget(root: &Path, id: &str) -> Result<()> {
        match fs::remove_file(directory(root)?.join(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}
