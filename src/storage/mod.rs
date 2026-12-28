//! Files are written to private staging directories and published by rename.
pub mod assets;
pub mod backup;
pub(crate) mod columnar;
pub mod database;
pub(crate) mod upgrade;
pub(crate) mod vault;
pub use database::Store;

use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub fn hash_file(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut BufReader::new(File::open(path)?), &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

pub fn write_json(path: &Path, data: &impl Serialize) -> Result<()> {
    let file = File::create_new(path).with_context(|| format!("创建 {}", path.display()))?;
    let mut w = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut w, data)?;
    w.write_all(b"\n")?;
    w.flush()?;
    w.get_ref().sync_all()?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    crate::domain::decode(&fs::read(path).with_context(|| format!("读取 {}", path.display()))?)
}

pub struct Staging {
    path: PathBuf,
    committed: bool,
}
impl Staging {
    pub fn new(destination: &Path) -> Result<Self> {
        ensure!(
            !destination.try_exists()?,
            "目标已存在，不会覆盖 {}",
            destination.display()
        );
        let parent = destination.parent().context("无效目标目录")?;
        fs::create_dir_all(parent)?;
        let path = parent.join(format!(".qtmp-{}", Uuid::new_v4()));
        fs::create_dir(&path)?;
        Ok(Self {
            path,
            committed: false,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn publish(mut self, destination: &Path) -> Result<()> {
        ensure!(
            !destination.try_exists()?,
            "目标已存在 {}",
            destination.display()
        );
        publish_directory(&self.path, destination).context("提交临时目录失败")?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(not(windows))]
fn publish_directory(src: &Path, destination: &Path) -> Result<()> {
    Ok(fs::rename(src, destination)?)
}

#[cfg(windows)]
fn publish_directory(src: &Path, destination: &Path) -> Result<()> {
    // A short-lived Windows handle to a newly created data file may block
    // renaming the parent directory. Never retry over a published result.
    for delay in [10, 25, 50, 100, 200, 400] {
        match fs::rename(src, destination) {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(e.raw_os_error(), Some(5 | 32 | 33))
                    && !destination.try_exists()? =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(!destination.try_exists()?, "结果已提交，不会覆盖");
    Ok(fs::rename(src, destination)?)
}
