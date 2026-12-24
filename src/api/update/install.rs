//! Stage both parts first, then change the portable installation only while
//! the data directory is idle and a verified backup is available.
use super::manifest::Verified;
use crate::storage::{Staging, Store, backup, database};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

const MB: usize = 1024 * 1024;
pub(super) struct Installation {
    pub web: PathBuf,
    pub exe: PathBuf,
}

pub(super) async fn idle(db: &Store) -> Result<()> {
    let busy: bool=sqlx::query_scalar(
    "SELECT EXISTS(SELECT 1 FROM desk_tasks WHERE state IN('starting','running','reconcile'))
         OR EXISTS(SELECT 1 FROM desk_dispatch WHERE state IN('sending','accepted','unknown'))
         OR EXISTS(SELECT 1 FROM desk_live_reviews WHERE task_id IS NULL AND created>=unixepoch()-300)
         OR EXISTS(SELECT 1 FROM jobs WHERE status IN('queued','running') OR lease_until>unixepoch())
         OR EXISTS(SELECT 1 FROM desk_follows WHERE enabled=1 OR lease_until>unixepoch())")
         .fetch_one(&db.app).await?;
    ensure!(
        !busy,
        "有运行、待对账、排队、待启动或自动回测任务。请在空闲时更新"
    );
    let dir = db.root.join("execution");
    if dir.is_dir() {
        for entry in walkdir::WalkDir::new(dir) {
            let entry = entry?;
            if entry.path().extension().is_some_and(|v| v == "sqlite3") {
                use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
                ensure!(entry.file_type().is_file(), "账本路径无效");
                let mut conn = SqliteConnection::connect_with(
                    &SqliteConnectOptions::new()
                        .filename(entry.path())
                        .read_only(true),
                )
                .await?;
                let open:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM intents WHERE status NOT IN ('filled','cancelled'))").fetch_one(&mut conn).await?;
                ensure!(!open, "执行账本有待核对记录，暂不更新");
            }
        }
    }
    Ok(())
}

fn unpack(bytes: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    GzDecoder::new(bytes)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "更新文件解压超限");
    Ok(data)
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().context("缺少安装目录")?)?;
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
fn safe_name(file: &str) -> bool {
    !file.is_empty()
        && file.len() <= 240
        && file.split('/').all(|s| {
            let base = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
            !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with('.')
                && !matches!(base.as_str(), "NUL" | "CON" | "PRN" | "AUX")
                && !["COM", "LPT"].iter().any(|prefix| {
                    base.strip_prefix(prefix)
                        .is_some_and(|suffix| suffix.parse::<u8>().is_ok())
                })
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        })
        && matches!(
            file.rsplit('.').next(),
            Some("html" | "css" | "js" | "svg" | "ico" | "png" | "webp" | "woff" | "woff2")
        )
}
fn extract_web(path: &Path, archive: &[u8], signed: &[u8]) -> Result<()> {
    let files: Vec<(String, String)> = serde_json::from_slice(&unpack(archive, 64 * MB)?)?;
    ensure!(files.len() <= 4096, "网页更新条目过多");
    let mut seen = std::collections::HashSet::new();
    for (name, body) in files {
        ensure!(
            safe_name(&name) && seen.insert(name.to_ascii_lowercase()),
            "网页更新包含无效或重复的路径"
        );
        save(&path.join(name), &STANDARD.decode(body)?)?;
    }
    for required in ["index.html", "lab/index.html", "research/index.html"] {
        ensure!(path.join(required).is_file(), "网页更新不完整");
    }
    save(&path.join("qx-release.json"), signed)
}
impl Installation {
    pub fn portable(&self) -> bool {
        cfg!(all(
            target_arch = "x86_64",
            any(target_os = "windows", target_os = "linux")
        )) && self
            .exe
            .parent()
            .is_some_and(|root| root.join("web") == self.web && root.join("SHA256SUMS").is_file())
    }
    async fn stage(&self, release: &Verified, dir: &Path, core: bool) -> Result<()> {
        let info = &release.info;
        let data = info.download("web", &info.web, 16 * MB).await?;
        extract_web(&dir.join("web"), &data, &release.envelope)?;
        if core {
            let (name, asset) = info.native()?;
            let gz = info.download(name, asset, 96 * MB).await?;
            let target = dir.join(self.exe.file_name().context("程序文件无效")?);
            save(&target, &unpack(&gz, 192 * MB)?)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
            }
            let out = hidden(&target).arg("--version").output()?;
            ensure!(
                out.status.success()
                    && String::from_utf8_lossy(&out.stdout)
                        .split_whitespace()
                        .last()
                        == Some(info.engine.as_str()),
                "程序版本与发行清单不一致"
            );
        }
        Ok(())
    }
    pub async fn install(
        &self,
        db: &Store,
        release: &Verified,
        core: bool,
    ) -> Result<Option<Restart>> {
        ensure!(self.portable(), "仅支持本机便携发行版自动安装");
        idle(db).await?;
        let id = Uuid::new_v4().simple().to_string();
        let root = self.exe.parent().context("程序路径无效")?;
        let target = root.join(format!(".qx-update-{id}"));
        let stage = Staging::new(&target)?;
        self.stage(release, stage.path(), core).await?;
        let data = db.root.as_ref().clone();
        let out = data
            .parent()
            .context("无法创建更新备份")?
            .join("backups")
            .join(format!("before-{}-{id}", release.info.version));
        let guard = database::lock(&data, true)
            .map_err(|_| anyhow::anyhow!("工作台正在写入，请稍后更新"))?;
        idle(db).await?;
        let root = data.clone();
        // File copying and SQLite integrity checks are blocking work.
        let guard = tokio::task::spawn_blocking(move || -> Result<_> {
            tokio::runtime::Handle::current()
                .block_on(backup::before_update(&root, &out, &guard))
                .context("更新前备份未通过校验，未替换文件")?;
            Ok(guard)
        })
        .await
        .context("更新前备份中断")??;
        idle(db).await?;
        stage.publish(&target)?;
        let mut switch = Switch::new(target);
        switch.replace(&self.web)?;
        if !core {
            switch.commit();
            return Ok(None);
        }
        switch.replace(&self.exe)?;
        Ok(Some(Restart {
            switch,
            guard,
            exe: self.exe.clone(),
            data,
        }))
    }
}

// All replacements are same-volume renames. A failed second move restores
// the first one. The previous files remain available under previous/.
struct Switch {
    stage: PathBuf,
    moved: Vec<PathBuf>,
}
impl Switch {
    fn new(stage: PathBuf) -> Self {
        Self {
            stage,
            moved: vec![],
        }
    }
    fn replace(&mut self, live: &Path) -> Result<()> {
        let name = live.file_name().context("无效更新路径")?;
        let backup = self.stage.join("previous");
        fs::create_dir_all(&backup)?;
        fs::rename(live, backup.join(name)).context("无法保留旧版程序或网页")?;
        self.moved.push(live.to_owned());
        fs::rename(self.stage.join(name), live).context("更新文件切换失败")?;
        Ok(())
    }
    fn commit(&mut self) {
        self.moved.clear();
    }
    fn rollback(&mut self) -> Result<()> {
        while let Some(path) = self.moved.last() {
            let name = path.file_name().context("缺少更新文件名")?;
            if path.try_exists()? {
                fs::rename(path, self.stage.join(name))?;
            }
            fs::rename(self.stage.join("previous").join(name), path)?;
            self.moved.pop();
        }
        Ok(())
    }
}
impl Drop for Switch {
    fn drop(&mut self) {
        if let Err(error) = self.rollback() {
            eprintln!("恢复旧程序失败 {error:#}");
        }
    }
}

fn hidden(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

pub(in crate::api) struct Restart {
    switch: Switch,
    guard: File,
    exe: PathBuf,
    data: PathBuf,
}
impl Restart {
    pub async fn launch(
        mut self,
        addr: SocketAddr,
        worker: bool,
        runner: bool,
        local_mcp: bool,
    ) -> Result<()> {
        let spawn = || {
            let mut cmd = hidden(&self.exe);
            // --no-open would otherwise disable the implicit desktop plugin on restart.
            cmd.env(
                "QUANTXZEMO_MCP_ORIGIN",
                if local_mcp { "local" } else { "off" },
            );
            cmd.arg("--data").arg(&self.data).args([
                "web",
                "--listen",
                &addr.to_string(),
                "--no-open",
            ]);
            if !worker {
                cmd.arg("--no-worker");
            }
            if !runner {
                cmd.arg("--no-runner");
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        drop(self.guard);
        let started = match spawn() {
            Ok(mut child) => {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(1))
                    .build()?;
                let started = tokio::time::Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if child.try_wait()?.is_some() {
                        break false;
                    }
                    if started.elapsed() >= Duration::from_secs(60) {
                        // A child that is still up may have accepted work.
                        // Never kill it or swap its files on a probe timeout.
                        self.switch.commit();
                        anyhow::bail!("新进程仍在运行，启动状态未确认，请检查本机服务");
                    }
                    if client
                        .get(format!("http://{addr}/health"))
                        .send()
                        .await
                        .is_ok_and(|r| r.status().is_success())
                    {
                        break true;
                    }
                }
            }
            Err(_) => false,
        };
        if started {
            self.switch.commit();
        } else {
            self.switch.rollback()?;
            spawn().context("启动失败，已恢复旧程序，请手动重启")?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pending_execution_or_reconciliation_prevents_update() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let db = Store::open(folder.path()).await?;
        idle(&db).await?;
        let file = folder.path().join("execution/gate/paper/a/ledger.sqlite3");
        let ledger = database::connect(&file, 1).await?;
        sqlx::query("CREATE TABLE intents(status TEXT)")
            .execute(&ledger)
            .await?;
        sqlx::query("INSERT INTO intents VALUES ('pending')")
            .execute(&ledger)
            .await?;
        assert!(idle(&db).await.is_err());
        sqlx::query("UPDATE intents SET status='filled'")
            .execute(&ledger)
            .await?;
        idle(&db).await?;
        Ok(())
    }
    #[test]
    fn rejects_traversal_and_device_names() {
        for path in [
            "../file.js",
            "/web/index.html",
            "a\\b.js",
            "x/COM1.js",
            "file.exe",
            "a/file.js:bad",
            "c:/site.js",
            "con.js",
        ] {
            assert!(!safe_name(path), "{path}");
        }
        assert!(safe_name("assets/index-Cb4CX_v8.js"));
    }
    #[test]
    fn restore_both_parts_when_second_rename_fails() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let staged = root.join("next");
        fs::create_dir(&staged)?;
        save(&root.join("web/index.html"), b"old")?;
        save(&root.join("binary"), b"old")?;
        save(&staged.join("web/index.html"), b"new")?;
        {
            let mut change = Switch::new(staged);
            change.replace(&root.join("web"))?;
            assert!(change.replace(&root.join("binary")).is_err());
        }
        assert_eq!(fs::read(root.join("web/index.html"))?, b"old");
        assert_eq!(fs::read(root.join("binary"))?, b"old");
        Ok(())
    }
}
