//! Portable, verifiable backups. Only named data classes enter the snapshot,
//! never session keys, WAL sidecars, logs, temporary attempts or lock files.
pub(crate) mod archive;
mod compact;
mod journal;
mod summary;
#[cfg(test)]
mod tests;
mod validate;
use super::{Staging, database::lock, hash_file, read_json, write_json};
use crate::{ENGINE_VERSION, workspace::path_id};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
pub use validate::verify;
use walkdir::WalkDir;

const FORMAT: &str = "quantxzemo.backup.v1";
const MANIFEST: &str = "backup.json";
const ACCOUNTS: &str = "auth/accounts.sqlite3";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub format: String,
    pub engine_version: String,
    pub created: i64,
    pub files: BTreeMap<String, FileInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileInfo {
    pub bytes: u64,
    pub sha256: String,
    pub database: bool,
}

fn relative(path: &Path) -> Result<String> {
    let s = path
        .to_str()
        .context("数据路径不是 UTF-8")?
        .replace('\\', "/");
    ensure!(safe(&s), "不允许的数据文件路径 {s}");
    Ok(s)
}

fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 600
        && s.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 160
                && !part.starts_with('.')
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                && path_id(
                    &part
                        .split('.')
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                )
        })
}
fn database_path(path: &str) -> bool {
    matches!(path, "app.sqlite3" | "market.sqlite3" | ACCOUNTS)
        || (path.starts_with("execution/")
            && path.ends_with("/ledger.sqlite3")
            && path.split('/').count() == 5)
}
fn allowed(path: &str) -> bool {
    if database_path(path) {
        return true;
    }
    let parts = path.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["market", "parquet", _, "manifest.json" | "bars.parquet"]
        | [
            "workspaces",
            _,
            "inputs",
            _,
            "manifest.json" | "bars.parquet",
        ]
        | ["workspaces", _, "runs", _, "job.json"] => true,
        ["workspaces", _, "signals", archive, file] => {
            archive.len() == 64
                && archive.bytes().all(|b| b.is_ascii_hexdigit())
                && (matches!(*file, "manifest.json" | "bars.index")
                    || crate::backtest::calibrated::PARTS.contains(file))
        }
        ["workspaces", _, "runs", _, "attempts", _, file] => crate::backtest::is_report_file(file),
        ["models", ..] | ["workspaces", _, "models", ..] => {
            path.ends_with(".json") || path.ends_with(".safetensors")
        }
        _ => false,
    }
}

async fn open(path: &Path, readonly: bool) -> Result<SqliteConnection> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(readonly)
        .create_if_missing(false)
        .pragma("trusted_schema", "OFF");
    Ok(SqliteConnection::connect_with(&opts).await?)
}
async fn integrity(path: &Path) -> Result<()> {
    let mut conn = open(path, true).await?;
    let check: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut conn)
        .await?;
    ensure!(check == "ok", "数据库完整性校验失败 {}", path.display());
    ensure!(
        sqlx::query("PRAGMA foreign_key_check")
            .fetch_optional(&mut conn)
            .await?
            .is_none(),
        "备份数据库外键不一致"
    );
    conn.close().await?;
    Ok(())
}
async fn copy_db(source: &Path, dest: &Path) -> Result<()> {
    let mut conn = open(source, true).await?;
    sqlx::query("VACUUM INTO ?")
        .bind(dest.to_str().context("目标路径错误")?)
        .execute(&mut conn)
        .await?;
    conn.close().await?;
    integrity(dest).await
}
fn copy_synced(src: &Path, dest: &Path) -> Result<()> {
    let mut input = File::open(src)?;
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(dest)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

// Before the tape exists, the queue's immutable input is the request stored
// in the app database. Require its digest even on cancelled/failed downloads.
struct Pending {
    workspace: String,
    input: PendingInput,
}

enum PendingInput {
    RequestOnly,
    Market(String),
    Calibrated(String),
}

async fn pending_markets(
    conn: &mut SqliteConnection,
) -> Result<std::collections::HashMap<String, Pending>> {
    let mut pending = std::collections::HashMap::new();
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='desk_market_jobs')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(pending);
    }
    let rows: Vec<(String, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT j.id,j.workspace,j.status,j.snapshot_sha256,d.metadata,d.source,
                j.finished IS NOT NULL AND j.lease_until IS NULL AND j.summary IS NULL
         FROM desk_market_jobs m JOIN desk_runs d ON m.job_id=d.job_id
         JOIN jobs j ON j.workspace=d.workspace AND j.id=d.job_id WHERE m.phase IS NOT NULL",
    )
    .fetch_all(&mut *conn)
    .await?;
    let archived = summary::archived(conn).await?;
    for (id, ws, status, sha, raw, source, settled) in rows {
        if archived.contains(&id) {
            continue;
        }
        let run = crate::workbench::report::decode(&raw)?;
        ensure!(
            status != "completed"
                && sha == crate::domain::fingerprint(&raw)?
                && run.source == source,
            "行情准备任务输入异常 {id}"
        );
        let projected = crate::workbench::calibration::selected(&run.profile);
        let input = if projected || run.trade_archive().is_some() {
            // phase records where preparation stopped. Failed/cancelled rows
            // cannot resume on restore; an explicit retry gets a new job ID.
            // Only resumable requests still need the external private files.
            ensure!(
                matches!(status.as_str(), "failed" | "cancelled"),
                "请等策略组件完成信号准备后再备份。任务 {id}"
            );
            ensure!(
                settled
                    && !crate::workbench::calibrated::selected(&run.profile)
                    && (!projected
                        || source.strip_prefix("derived-").is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })),
                "策略组件准备记录异常，无法备份。任务 {id}"
            );
            PendingInput::RequestOnly
        } else if let Some(job) = run.calibrated_job()? {
            PendingInput::Calibrated(job.data.archive.context("校准任务缺少归档标识")?)
        } else if run.binance_daily() || matches!(source.as_str(), "public" | "sample") {
            // A verified public download has no user-supplied archive ID.
            // Completed snapshots are still checked by the regular run path.
            PendingInput::RequestOnly
        } else {
            PendingInput::Market(source)
        };
        pending.insert(
            id,
            Pending {
                workspace: ws,
                input,
            },
        );
    }
    Ok(pending)
}

async fn committed(root: &Path, compact: bool) -> Result<HashSet<String>> {
    let mut approved = HashSet::new();
    if !root.join("app.sqlite3").is_file() {
        return Ok(approved);
    }
    let mut db = open(&root.join("app.sqlite3"), true).await?;
    if compact {
        compact::ensure_idle(&mut db).await?;
    }
    let rows: Vec<(String, String, Option<String>, String)> =
        sqlx::query_as("SELECT workspace,id,attempt,status FROM jobs")
            .fetch_all(&mut db)
            .await?;
    let archived = summary::archived(&mut db).await?;
    let pending = pending_markets(&mut db).await?;
    db.close().await?;
    for (ws, id, attempt, status) in rows {
        if archived.contains(&id) || pending.contains_key(&id) {
            continue;
        }
        let base = format!("workspaces/{ws}/runs/{id}");
        if !compact || status != "completed" {
            approved.insert(format!("{base}/job.json"));
        }
        if status == "completed" {
            let name = attempt.context("已完成任务缺少尝试编号")?;
            let folder = format!("{base}/attempts/{name}");
            ensure!(safe(&folder), "任务路径无效");

            approved.insert(folder);
        }
    }
    Ok(approved)
}

/// Restore never overwrites an existing file, even if a directory was populated
/// between validation and publication.
fn output_stage(source: &Path, output: &Path, allow_empty: bool) -> Result<Staging> {
    let absolute = std::path::absolute(output)?;
    ensure!(absolute.file_name().is_some(), "不能使用卷根目录");
    if output.try_exists()? {
        let info = fs::symlink_metadata(output)?;
        ensure!(
            allow_empty
                && info.is_dir()
                && !info.is_symlink()
                && fs::read_dir(output)?.next().is_none(),
            "目标目录非空或已存在，拒绝覆盖"
        );
    }
    let parent = absolute.parent().context("缺少父目录")?;
    let original = fs::canonicalize(source)?;
    let anchor = parent
        .ancestors()
        .find(|p| p.exists())
        .context("父目录不可用")?;
    ensure!(
        !fs::canonicalize(anchor)?.starts_with(&original),
        "输出不能位于源目录内"
    );
    fs::create_dir_all(parent)?;
    let location = fs::canonicalize(parent)?.join(absolute.file_name().unwrap());
    ensure!(
        !location.starts_with(&original) && !original.starts_with(&location),
        "备份、数据与还原目录必须独立"
    );
    Staging::new(&parent.join(format!(".restore-{}", uuid::Uuid::new_v4())))
}

/// Build a clean credentials database rather than copying session rows or WAL.
async fn copy_accounts(root: &Path, data: &Path) -> Result<()> {
    let source = root.join(ACCOUNTS);
    ensure!(
        !root.join("auth").symlink_metadata()?.is_symlink()
            && source.symlink_metadata()?.file_type().is_file(),
        "账号库不存在或路径不安全"
    );
    let dest = data.join(ACCOUNTS);
    fs::create_dir_all(dest.parent().unwrap())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&dest)?;
    let mut db = open(&dest, false).await?;
    sqlx::migrate!("migrations/auth").run(&mut db).await?;
    sqlx::query("ATTACH DATABASE ? AS original")
        .bind(source.to_str().context("账号路径无效")?)
        .execute(&mut db)
        .await?;
    sqlx::query(
        "INSERT INTO main.accounts(workspace, username, canonical, verifier, created)
        SELECT workspace, username, canonical, verifier, created FROM original.accounts",
    )
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO main.shares(owner,viewer) SELECT owner,viewer FROM original.shares")
        .execute(&mut db)
        .await?;
    // Keep administrators and closed registration on restore. Invitation
    // capabilities, like sessions, must never be resurrected by a backup.
    sqlx::raw_sql(include_str!("../../migrations/desk/invitations.sql"))
        .execute(&mut db)
        .await?;
    let roles:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM original.sqlite_master WHERE type='table' AND name='administrators')")
        .fetch_one(&mut db).await?;
    if roles {
        sqlx::raw_sql("DELETE FROM main.administrators;
            INSERT INTO main.administrators SELECT workspace FROM original.administrators;
            UPDATE main.registration_policy SET required=(SELECT required FROM original.registration_policy WHERE id=1) WHERE id=1;")
            .execute(&mut db).await?;
    }
    db.close().await?;
    integrity(&dest).await
}

pub async fn create(root: &Path, output: &Path) -> Result<Backup> {
    snapshot(root, output, false).await
}

pub async fn snapshot(root: &Path, output: &Path, include_accounts: bool) -> Result<Backup> {
    save(root, output, include_accounts, false).await
}

/// Build the same summary-only backup used for upgrades.
pub async fn summary_snapshot(
    root: &Path,
    output: &Path,
    include_accounts: bool,
) -> Result<Backup> {
    ensure!(root.is_dir(), "数据目录不存在");
    let _guard = lock(root, true).context("有写入事务，暂时无法取得一致快照")?;
    summary::snapshot(root, output, include_accounts, None).await
}

/// Manual v2 backups retain complete immutable reports.
pub async fn compact_snapshot(
    root: &Path,
    output: &Path,
    include_accounts: bool,
) -> Result<Backup> {
    save(root, output, include_accounts, true).await
}

async fn save(root: &Path, output: &Path, include_accounts: bool, compact: bool) -> Result<Backup> {
    ensure!(root.is_dir(), "数据目录不存在");
    let guard = lock(root, true).context("有写入事务，暂时无法取得一致快照")?;
    snapshot_files(root, output, include_accounts, compact, Some(guard)).await
}

/// The updater already holds the exclusive guard and keeps it across cutover.
pub(crate) async fn before_update(root: &Path, output: &Path, _guard: &File) -> Result<Backup> {
    summary::snapshot(root, output, true, None).await
}

async fn snapshot_files(
    root: &Path,
    output: &Path,
    include_accounts: bool,
    compact: bool,
    guard: Option<File>,
) -> Result<Backup> {
    let stage = output_stage(root, output, false)?;
    let approved = committed(root, compact).await?;
    let mut files = BTreeMap::new();
    let mut selected = Vec::new();
    let data = stage.path().join("data");
    if include_accounts {
        copy_accounts(root, &data).await?;
        selected.push((ACCOUNTS.to_string(), ACCOUNTS.to_string()));
    }
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if name.starts_with('.') {
                return false;
            }
            if compact
                && ((entry.depth() == 1 && name == "market")
                    || (entry.depth() == 3
                        && name == "inputs"
                        && entry.path().starts_with(root.join("workspaces"))))
            {
                return false;
            }
            if entry.depth() == 1 && entry.file_type().is_dir() {
                return matches!(
                    name.as_ref(),
                    "market" | "execution" | "workspaces" | "models"
                );
            }
            true
        });
    for entry in walker {
        let entry = entry?;
        let src = entry.path();
        ensure!(
            !entry.file_type().is_symlink(),
            "不备份链接 {}",
            src.display()
        );
        if !entry.file_type().is_file() {
            continue;
        }
        let raw = src.strip_prefix(root)?;
        let name = raw.to_string_lossy().replace('\\', "/");
        let rel = if compact {
            compact::source(&name)
        } else {
            name
        };
        if !allowed(&rel) || compact && !compact::keep(&rel) {
            continue;
        }
        let original = relative(raw)?;
        if rel.starts_with("workspaces/") && rel.split('/').nth(2) == Some("runs") {
            let folder = rel.rsplit_once('/').unwrap().0;
            if !approved.contains(&rel) && !approved.contains(folder) {
                continue;
            }
        }
        if database_path(&rel) {
            let dest = data.join(&rel);
            fs::create_dir_all(dest.parent().unwrap())?;
            copy_db(src, &dest).await?;
        }
        selected.push((original, rel));
    }
    // Reports and archives are immutable once published. Do not hold up a
    // running trader for their potentially long file copies or checksums.
    drop(guard);
    for (original, rel) in selected {
        let dest = data.join(&rel);
        let database = database_path(&rel);
        if !database {
            // A restored decision record and its reimported bundle can
            // address the same file. Never silently choose between copies.
            if compact && files.contains_key(&rel) {
                ensure!(
                    hash_file(&dest)? == hash_file(&root.join(&original))?,
                    "同一归档的策略信号不一致 {rel}"
                );
                continue;
            }
            fs::create_dir_all(dest.parent().unwrap())?;
            copy_synced(&root.join(&original), &dest)?;
        }
        files.insert(
            rel,
            FileInfo {
                bytes: dest.metadata()?.len(),
                sha256: hash_file(&dest)?,
                database,
            },
        );
    }
    ensure!(!files.is_empty(), "数据目录没有可备份的数据库或输入");
    for file in &approved {
        if file.ends_with("/job.json") {
            ensure!(files.contains_key(file), "缺少任务输入快照 {file}");
        }
    }
    let manifest = Backup {
        format: if compact { compact::FORMAT } else { FORMAT }.into(),
        engine_version: ENGINE_VERSION.into(),
        created: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64,
        files,
    };
    publish(stage, output, manifest).await
}

async fn publish(stage: Staging, output: &Path, manifest: Backup) -> Result<Backup> {
    let meta = stage.path().join(MANIFEST);
    write_json(&meta, &manifest)?;
    fs::write(stage.path().join("backup.sha256"), hash_file(&meta)?)?;
    verify(stage.path()).await?;
    stage.publish(output)?;
    Ok(manifest)
}

pub async fn restore(source: &Path, output: &Path) -> Result<Backup> {
    let manifest = verify(source).await?;
    let stage = output_stage(source, output, true)?;
    for (rel, item) in &manifest.files {
        let path = if manifest.is_compact() {
            stage.path().join(compact::destination(rel))
        } else {
            stage.path().join(rel)
        };
        fs::create_dir_all(path.parent().unwrap())?;
        copy_synced(&source.join("data").join(rel), &path)?;
        ensure!(hash_file(&path)? == item.sha256, "还原写入不一致 {rel}");
        if manifest.is_compact()
            && let Some(job) = compact::run_job(rel)
        {
            let job = stage.path().join(job);
            copy_synced(&path, &job)?;
            ensure!(hash_file(&job)? == item.sha256, "还原任务快照不一致 {rel}");
        }
    }
    let app = stage.path().join("app.sqlite3");
    if app.exists() {
        let mut db = open(&app, false).await?;
        sqlx::query(
            "UPDATE jobs SET status='queued',attempt=NULL,started=NULL,lease_until=NULL,done=0
            WHERE status='running'",
        )
        .execute(&mut db)
        .await?;
        db.close().await?;
        integrity(&app).await?;
    }
    fs::write(
        stage.path().join("TRADING_DISABLED"),
        "Restored data. Verify the isolated paper ledger before starting.\n",
    )?;
    if manifest.summary_only() {
        fs::write(
            stage.path().join("SUMMARY_RESTORE"),
            "Historical backtests contain summaries only. Run a new backtest to regenerate detail.\n",
        )?;
    } else if manifest.is_compact() {
        fs::write(
            stage.path().join("COMPACT_RESTORE"),
            "Reports and account records restored without market archives. Reimport original data for replay.\n",
        )?;
    }
    if output.try_exists()? {
        fs::remove_dir(output).context("恢复目标已变化，拒绝覆盖")?;
    }
    stage.publish(output)?;
    Ok(manifest)
}
