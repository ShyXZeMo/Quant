//! Export an already published, verified snapshot. Never walk the directory
//! when serving a download: the manifest is the complete list of data files.
use super::{ACCOUNTS, Backup, MANIFEST, validate, verify};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub(crate) struct Summary {
    pub created: i64,
    pub bytes: u64,
}

pub(crate) fn summary(root: &Path) -> Result<Summary> {
    let m = validate::manifest(root)?;
    ensure!(m.files.contains_key(ACCOUNTS), "备份缺少账号");
    let mut bytes = 0u64;
    for entry in m.files.values() {
        bytes = bytes
            .checked_add(entry.bytes)
            .ok_or_else(|| anyhow::anyhow!("备份大小无效"))?;
    }
    Ok(Summary {
        created: m.created,
        bytes,
    })
}

pub(crate) struct Archive {
    root: PathBuf,
    manifest: Backup,
}

impl Archive {
    pub(crate) async fn verified(root: PathBuf) -> Result<Self> {
        let manifest = verify(&root).await?;
        ensure!(manifest.files.contains_key(ACCOUNTS), "备份缺少账号");
        Ok(Self { root, manifest })
    }

    pub(crate) fn write(self, dest: impl Write) -> Result<()> {
        let mut zip = ZipWriter::new_stream(BufWriter::with_capacity(128 * 1024, dest));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(1))
            .unix_permissions(0o600);
        let mut add = |name: &str, size: Option<u64>| -> Result<()> {
            let path = self.root.join(name);
            let meta = fs::symlink_metadata(&path)?;
            ensure!(
                meta.is_file() && size.is_none_or(|n| n == meta.len()),
                "备份文件已变化"
            );
            let mut file = File::open(&path)?;
            // Streaming writers need to decide whether to reserve ZIP64 up front.
            zip.start_file(name, options.large_file(meta.len() >= 4_000_000_000))?;
            ensure!(
                io::copy(&mut file, &mut zip)? == meta.len(),
                "备份读取不完整"
            );
            Ok(())
        };
        add(MANIFEST, None)?;
        add("backup.sha256", None)?;
        for (name, info) in &self.manifest.files {
            add(&format!("data/{name}"), Some(info.bytes))?;
        }
        zip.finish()?.flush()?;
        Ok(())
    }
}
