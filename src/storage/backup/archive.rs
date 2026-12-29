//! Export an already published, verified snapshot. Never walk the directory
//! when serving a download: the manifest is the complete list of data files.
use super::{ACCOUNTS, Backup, MANIFEST, compact, validate, verify};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Delivery {
    Full,
    Compact,
    Summary,
}

pub(crate) struct Summary {
    pub created: i64,
    pub compact: bool,
    pub summary_only: bool,
    pub stored_bytes: u64,
    pub bytes: u64,
    pub groups: BTreeMap<&'static str, u64>,
}

// Only aggregate sizes leave this layer. Names and identifiers in the
// manifest may identify other users of the same installation.
fn category(name: &str) -> &'static str {
    match name.split('/').collect::<Vec<_>>().as_slice() {
        ["market.sqlite3"] => "market",
        ["market", "parquet", ..] | ["workspaces", _, "inputs", ..] => "bars",
        ["workspaces", _, "runs", _, "job.json"] => "jobs",
        ["workspaces", _, "runs", ..] => "reports",
        ["workspaces", _, "signals", ..] => "signals",
        ["models", ..] | ["workspaces", _, "models", ..] => "models",
        ["execution", ..] => "ledgers",
        _ => "system",
    }
}

pub(crate) fn summary(root: &Path, mode: Delivery) -> Result<Summary> {
    let m = validate::manifest(root)?;
    ensure!(m.files.contains_key(ACCOUNTS), "备份缺少账号");
    let stored_bytes = m
        .files
        .values()
        .try_fold(0u64, |sum, f| sum.checked_add(f.bytes))
        .ok_or_else(|| anyhow::anyhow!("备份大小无效"))?;
    let m = if mode == Delivery::Compact && !m.is_compact() {
        compact::project(&m)
    } else {
        m
    };
    let mut bytes = 0u64;
    let mut groups = BTreeMap::new();
    let summary_only = m.summary_only() || mode == Delivery::Summary;
    for (name, entry) in &m.files {
        if summary_only && !super::summary::keep(name) {
            continue;
        }
        bytes = bytes
            .checked_add(entry.bytes)
            .ok_or_else(|| anyhow::anyhow!("备份大小无效"))?;
        *groups.entry(category(name)).or_default() += entry.bytes;
    }
    Ok(Summary {
        created: m.created,
        compact: summary_only || m.is_compact(),
        summary_only,
        stored_bytes,
        bytes,
        groups,
    })
}

pub(crate) struct Archive {
    root: PathBuf,
    manifest: Backup,
    projection: Option<Backup>,
    staged: Option<super::Staging>,
}

impl Archive {
    pub(crate) async fn verified(root: PathBuf) -> Result<Self> {
        let manifest = verify(&root).await?;
        ensure!(manifest.files.contains_key(ACCOUNTS), "备份缺少账号");
        Ok(Self {
            root,
            manifest,
            projection: None,
            staged: None,
        })
    }

    pub(crate) async fn transfer(root: PathBuf, mode: Delivery) -> Result<Self> {
        let mut source = Self::verified(root).await?;
        if mode == Delivery::Summary && !source.manifest.summary_only() {
            // A pre-v3 manager made the snapshot. Repackage the immutable
            // snapshot, never the running site, with reproducible metadata.
            let tmp = super::Staging::new(
                &source
                    .root
                    .with_file_name(format!(".export-{}", uuid::Uuid::new_v4())),
            )?;
            let target = tmp.path().join("summary");
            source.projection = Some(
                super::summary::snapshot(
                    &source.root.join("data"),
                    &target,
                    true,
                    Some(&source.manifest),
                )
                .await?,
            );
            source.staged = Some(tmp);
        } else if mode == Delivery::Compact && !source.manifest.is_compact() {
            let projected = compact::project(&source.manifest);
            validate::verify_references(&source.root.join("data"), &projected).await?;
            source.projection = Some(projected);
        }
        Ok(source)
    }

    pub(crate) fn identity(&self) -> Result<String> {
        crate::domain::fingerprint(&(&self.manifest, &self.projection))
    }

    // Only discard a verified, self-contained upgrade snapshot. An extra
    // file (even one omitted from the export), link or mount vetoes removal.
    pub(crate) fn retire(self) -> Result<()> {
        let root = self.root;
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "备份位置已变化"
        );
        let mut expected = HashSet::from([root.join(MANIFEST), root.join("backup.sha256")]);
        for path in self.manifest.files.keys() {
            expected.insert(root.join("data").join(path));
        }
        let dirs: HashSet<_> = expected
            .iter()
            .flat_map(|p| p.ancestors().skip(1).take_while(|d| d.starts_with(&root)))
            .collect();
        for entry in walkdir::WalkDir::new(&root)
            .follow_links(false)
            .same_file_system(true)
        {
            let entry = entry?;
            let path = entry.path();
            ensure!(
                (entry.file_type().is_file() && expected.contains(path))
                    || (entry.file_type().is_dir() && dirs.contains(path)),
                "备份目录中存在未下载的内容"
            );
        }
        // Detach this single backup from the public index atomically. Only
        // unlink the exact manifest files. Never recursively delete a tree.
        let retired = root.with_file_name(format!(".retired-{}", uuid::Uuid::new_v4().simple()));
        let mut dirs = dirs.into_iter().collect::<Vec<_>>();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        fs::rename(&root, &retired)?;
        for file in &expected {
            fs::remove_file(retired.join(file.strip_prefix(&root)?))?;
        }
        for dir in dirs {
            fs::remove_dir(retired.join(dir.strip_prefix(&root)?))?;
        }
        #[cfg(unix)]
        File::open(root.parent().unwrap())?.sync_all()?;
        Ok(())
    }

    pub(crate) fn write(&self, dest: impl Write) -> Result<()> {
        let mut zip = ZipWriter::new_stream(BufWriter::with_capacity(128 * 1024, dest));
        let options = SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::default())
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(1))
            .unix_permissions(0o600);
        if let Some(projected) = &self.projection {
            let mut bytes = serde_json::to_vec_pretty(projected)?;
            bytes.push(b'\n');
            zip.start_file(MANIFEST, options)?;
            zip.write_all(&bytes)?;
            zip.start_file("backup.sha256", options)?;
            zip.write_all(hex::encode(Sha256::digest(bytes)).as_bytes())?;
        }
        let exported = self
            .staged
            .as_ref()
            .map(|s| s.path().join("summary"))
            .unwrap_or_else(|| self.root.clone());
        let mut add = |name: &str, size: Option<u64>| -> Result<()> {
            let path = exported.join(name);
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
        if self.projection.is_none() {
            add(MANIFEST, None)?;
            add("backup.sha256", None)?;
        }
        for (name, info) in &self.projection.as_ref().unwrap_or(&self.manifest).files {
            add(&format!("data/{name}"), Some(info.bytes))?;
        }
        zip.finish()?.flush()?;
        Ok(())
    }
}
