//! A deployment reuses the portable installer's signature, extraction, idle
//! and summary-backup checks. Only the final pointer switch differs.
use super::super::{
    install::{self, Installation},
    manifest::{self, Release, Verified, version},
};
use crate::storage::{Staging, backup, database, upgrade};
use anyhow::{Context, Result, ensure};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::{OpenOptionsExt, symlink},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Layout {
    pub root: PathBuf,
    pub data: PathBuf,
    pub downloads: PathBuf,
}

fn directory(p: &Path) -> Result<PathBuf> {
    fs::create_dir_all(p)?;
    ensure!(
        p.symlink_metadata()?.is_dir() && p.canonicalize()? == p,
        "目录必须独立且不可为符号链接 {}",
        p.display()
    );
    Ok(p.to_owned())
}
async fn read_only(path: &Path) -> Result<SqliteConnection> {
    ensure!(path.symlink_metadata()?.is_file(), "站点数据库路径无效");
    Ok(
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path).read_only(true))
            .await?,
    )
}

impl Layout {
    pub fn open(root: &Path, data: Option<PathBuf>, init: bool) -> Result<(Self, File)> {
        if init {
            fs::create_dir_all(root)?;
        }
        let root = root
            .canonicalize()
            .context("找不到部署目录，新站点请使用 --init")?;
        let lease = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(root.join(".launcher.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lease).context("已有部署进程")?;
        let data = match data {
            Some(path) => std::path::absolute(path)?,
            None => root.join("data"),
        };
        let releases = root.join("releases");
        let downloads = root.join("backups/updates");
        ensure!(
            data != root
                && !root.starts_with(&data)
                && !data.starts_with(&releases)
                && !data.starts_with(root.join("current"))
                && !data.starts_with(root.join("backups")),
            "站点数据目录须与版本和备份隔离"
        );
        let current = root.join("current");
        let existing = current.symlink_metadata().is_ok();
        if existing {
            ensure!(
                current.symlink_metadata()?.is_symlink()
                    && data.join("app.sqlite3").is_file()
                    && data.join("auth/accounts.sqlite3").is_file(),
                "已有站点缺少版本指针、应用或账户库，拒绝初始化空站点"
            );
        } else {
            ensure!(init, "未发现已部署站点，请核对目录。仅首次安装可用 --init");
            ensure!(
                !data.try_exists()? || fs::read_dir(&data)?.next().is_none(),
                "已有数据但缺少版本指针，拒绝覆盖"
            );
            ensure!(
                !releases.try_exists()? || fs::read_dir(&releases)?.next().is_none(),
                "已有版本目录，拒绝重新初始化"
            );
        }
        directory(&releases)?;
        let data = directory(&data)?;
        let downloads = directory(&downloads)?;
        Ok((
            Self {
                root,
                data,
                downloads,
            },
            lease,
        ))
    }
    pub fn pointer(&self) -> PathBuf {
        self.root.join("current")
    }
    pub fn target(&self) -> Result<PathBuf> {
        let dir = fs::read_link(self.pointer())?;
        self.verify_dir(&dir)?;
        Ok(dir)
    }
    fn verify_dir(&self, dir: &Path) -> Result<()> {
        let path = self.root.join(dir);
        ensure!(
            dir.parent() == Some(Path::new("releases"))
                && path.canonicalize()? == path
                && path.join("quantxzemo").symlink_metadata()?.is_file()
                && path.join("web").symlink_metadata()?.is_dir()
                && path
                    .join("web/qx-release.json")
                    .symlink_metadata()?
                    .is_file(),
            "部署目录不完整或不在本地版本库中"
        );
        Ok(())
    }
    pub fn release(&self) -> Result<Release> {
        let path = self.root.join(self.target()?).join("web/qx-release.json");
        ensure!(path.metadata()?.len() <= 32768, "发行清单过大");
        let r = Release::verified(&fs::read(path)?)?;
        r.native()?;
        ensure!(version(&r.engine)? >= [0, 4, 8], "请先安装兼容的签名发行版");
        Ok(r)
    }
    pub fn switch(&self, dir: &Path) -> Result<()> {
        self.verify_dir(dir)?;
        let temp = self.root.join(format!(".switch-{}", Uuid::new_v4()));
        symlink(dir, &temp)?;
        fs::rename(temp, self.pointer())?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
    pub async fn stage(&self, release: &Verified) -> Result<PathBuf> {
        let dir = PathBuf::from("releases").join(format!(
            "{}-{}",
            release.info.version,
            Uuid::new_v4().simple()
        ));
        let path = self.root.join(&dir);
        let stage = Staging::new(&path)?;
        let root = self.pointer();
        let app = Installation {
            web: root.join("web"),
            exe: root.join("quantxzemo"),
        };
        app.stage(release, stage.path(), true).await?;
        stage.publish(&path)?;
        Ok(dir)
    }
    pub async fn prepare(&self) -> Result<bool> {
        let first = self.pointer().symlink_metadata().is_err();
        if first {
            let release = manifest::latest().await?;
            ensure!(
                version(&release.info.engine)? >= version(crate::VERSION)?,
                "首次安装拒绝降级"
            );
            self.switch(&self.stage(&release).await?)?;
        }
        self.release()?;
        let needs_owner = first
            || sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT 1 FROM accounts)")
                .fetch_one(&mut read_only(&self.data.join("auth/accounts.sqlite3")).await?)
                .await?;
        let path = self.root.join("invite.txt");
        if needs_owner
            && !path.symlink_metadata().is_ok_and(|m| {
                m.is_file()
                    && m.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() < 86400)
            })
        {
            let tmp = self.root.join(format!(".invite-{}", Uuid::new_v4()));
            let mut file = File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?;
            writeln!(file, "{}", Uuid::new_v4().simple())?;
            file.sync_all()?;
            fs::rename(tmp, path)?;
            println!("首个站点所有者可用部署目录的 invite.txt 注册，24 小时内有效");
        }
        Ok(first)
    }
    pub async fn idle(&self) -> Result<()> {
        let mut db = read_only(&self.data.join("app.sqlite3")).await?;
        upgrade::ensure_idle(&mut db).await?;
        install::idle_ledgers(&self.data).await
    }
    pub async fn runner_ready(&self, live: bool) -> Result<bool> {
        let mut conn = read_only(&self.data.join("app.sqlite3")).await?;
        Ok(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM desk_runner WHERE singleton=1 AND unixepoch()-heartbeat BETWEEN 0 AND 20 AND live=?)").bind(live).fetch_one(&mut conn).await?)
    }
    pub async fn freeze(&self) -> Result<File> {
        let lock = database::lock(&self.data, true)?;
        self.idle().await?;
        Ok(lock)
    }
    pub async fn backup(&self, tag: &str, guard: &File) -> Result<()> {
        version(tag)?;
        let name = format!("before-{tag}-{}", Uuid::new_v4().simple());
        let path = self.downloads.join(&name);
        backup::before_update(&self.data, &path, guard)
            .await
            .context("站点更新前汇总备份校验失败")?;
        File::open(&self.downloads)?.sync_all()?;
        println!("Backup verified: {name}");
        Ok(())
    }
}
