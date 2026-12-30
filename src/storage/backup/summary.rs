//! Recovery policy for upgrades. Raw research data never crosses this boundary.
//! Work only on a private copy of app.sqlite3, including when an older manager
//! created the original backup. Financial evidence stays in the journal.
use super::{
    ACCOUNTS, Backup, FileInfo, allowed, compact, copy_accounts, copy_db, copy_synced,
    database_path, hash_file, integrity, open, output_stage, relative, safe,
};
use anyhow::{Context, Result, ensure};
use sqlx::{Connection, SqliteConnection};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use walkdir::WalkDir;

const FORMAT: &str = "quantxzemo.backup.summary.v3";
const JOBS: &str = include_str!("../../../migrations/desk/summary_jobs.sql");
const APP: &str = "app.sqlite3";

impl Backup {
    pub fn summary_only(&self) -> bool {
        self.format == FORMAT
    }
    pub fn label(&self) -> &'static str {
        if self.summary_only() {
            "回测汇总"
        } else if self.is_compact() {
            "精简"
        } else {
            "完整"
        }
    }
}

pub(super) fn keep(name: &str) -> bool {
    allowed(name)
        && (matches!(name, APP | ACCOUNTS)
            || name.starts_with("execution/")
            || matches!(
                name.split('/').collect::<Vec<_>>().as_slice(),
                ["models", ..] | ["workspaces", _, "models", ..]
            ))
}

async fn table(db: &mut SqliteConnection, name: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
    )
    .bind(name)
    .fetch_one(db)
    .await?)
}

// Older v1/v2 snapshots do not have this table. Never infer summary-only
// from a missing report, an empty attempt ID or the existence of a marker file.
pub(super) async fn archived(db: &mut SqliteConnection) -> Result<HashSet<String>> {
    if !table(db, "desk_summary_jobs").await? {
        return Ok(HashSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar("SELECT job_id FROM desk_summary_jobs")
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

// A native job may be saved as a version or a draft, complete with inline
// observations. Keep strategy, instrument, source configuration and time bounds.
const INPUTS: [&str; 10] = [
    "$.data.bars",
    "$.data.warmup_5m",
    "$.data.signal_bars",
    "$.data.open_interest",
    "$.data.events",
    "$.data.references",
    "$.data.cross",
    "$.data.replacements",
    "$.basis",
    "$.data.trades",
];

const EPHEMERAL: [&str; 4] = [
    "desk_follow_parts",
    "desk_follow_exports",
    "desk_replay_progress",
    "desk_runner",
];

async fn clean(path: &Path) -> Result<()> {
    let mut db = open(path, false).await?;
    compact::ensure_idle(&mut db).await?;
    sqlx::query("PRAGMA journal_mode=DELETE")
        .execute(&mut db)
        .await?;
    let mut tx = db.begin().await?;
    sqlx::raw_sql(JOBS).execute(&mut *tx).await?;
    sqlx::raw_sql("INSERT OR IGNORE INTO desk_summary_jobs SELECT id FROM jobs;
        UPDATE jobs SET attempt=NULL,lease_until=NULL WHERE attempt IS NOT NULL OR lease_until IS NOT NULL;
        UPDATE desk_follows SET state=NULL,state_hash=NULL,lease=NULL,lease_until=NULL;")
        .execute(&mut *tx).await?;
    // A summary contains a final count, not the last hundred alerts or
    // pending simulated order objects. Do not change the live application's rows.
    for name in ["jobs", "desk_follows"] {
        sqlx::query(&format!(
            "UPDATE {name} SET summary=json_replace(summary,
            '$.pending',json('[]'),'$.protection.events',json('[]'))
            WHERE summary IS NOT NULL AND (json_array_length(summary,'$.pending')>0
            OR json_array_length(summary,'$.protection.events')>0)"
        ))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE desk_tasks SET feed_state=NULL,recovery=NULL WHERE feed_state IS NOT NULL OR recovery IS NOT NULL")
        .execute(&mut *tx)
        .await?;
    for name in EPHEMERAL {
        if table(&mut tx, name).await? {
            sqlx::query(&format!("DELETE FROM {name}"))
                .execute(&mut *tx)
                .await?;
        }
    }
    if table(&mut tx, "desk_direct").await? {
        sqlx::query("UPDATE desk_direct SET initial_job=NULL WHERE initial_job IS NOT NULL")
            .execute(&mut *tx)
            .await?;
    }
    let paths = INPUTS.join("','");
    for name in ["versions", "drafts"] {
        sqlx::query(&format!(
            "UPDATE {name} SET content=json_remove(content,'{paths}')
            WHERE kind='strategy' AND json_extract(content,'$.format')=?"
        ))
        .bind(crate::config::JOB_FORMAT)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    // Do not ship stale payloads in SQLite free pages after removing checkpoints.
    sqlx::query("VACUUM").execute(&mut db).await?;
    db.close().await?;
    integrity(path).await
}

pub(super) async fn check(db: &mut SqliteConnection) -> Result<()> {
    ensure!(table(db, "desk_summary_jobs").await?, "回测汇总索引缺失");
    let bad: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs j LEFT JOIN desk_summary_jobs a ON a.job_id=j.id
        WHERE a.job_id IS NULL OR j.attempt IS NOT NULL OR j.lease_until IS NOT NULL
        OR j.status NOT IN ('completed','failed','cancelled')
        OR (j.status='completed')<>(j.summary IS NOT NULL))
        OR EXISTS(SELECT 1 FROM desk_follows WHERE state IS NOT NULL OR state_hash IS NOT NULL)",
    )
    .fetch_one(&mut *db)
    .await?;
    ensure!(!bad, "回测汇总或任务状态不完整");
    let cache: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_tasks WHERE feed_state IS NOT NULL)")
            .fetch_one(&mut *db)
            .await?;
    ensure!(!cache, "交易任务带有行情检查点");
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM jobs WHERE status='completed'
        UNION ALL SELECT summary FROM desk_follows WHERE summary IS NOT NULL",
    )
    .fetch_all(&mut *db)
    .await?;
    for raw in rows {
        let record: crate::backtest::Summary =
            serde_json::from_str(&raw).context("回测汇总无效")?;
        ensure!(
            record.pending.is_empty() && record.protection.is_none_or(|x| x.events.is_empty()),
            "回测汇总包含过程明细"
        );
    }
    for name in EPHEMERAL {
        if table(db, name).await? {
            let any: bool = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {name})"))
                .fetch_one(&mut *db)
                .await?;
            ensure!(!any, "升级备份包含运行缓存");
        }
    }
    if table(db, "desk_direct").await? {
        let any: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM desk_direct WHERE initial_job IS NOT NULL)",
        )
        .fetch_one(&mut *db)
        .await?;
        ensure!(!any, "升级备份包含预热行情");
    }
    for name in ["versions", "drafts"] {
        let test = INPUTS
            .iter()
            .map(|p| format!("json_type(content,'{p}') IS NOT NULL"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let any: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM {name} WHERE kind='strategy'
            AND json_extract(content,'$.format')=? AND ({test}))"
        ))
        .bind(crate::config::JOB_FORMAT)
        .fetch_one(&mut *db)
        .await?;
        ensure!(!any, "策略快照包含原始行情或回测样本");
    }
    Ok(())
}

// Never descend into tapes, signals, runs, follows or caches, even to enumerate
// them. Only model weights/configuration and final execution journals are files.
fn selected(root: &Path) -> Result<Vec<String>> {
    let mut names = vec![APP.to_owned()];
    for folder in ["execution", "models", "workspaces"] {
        let base = root.join(folder);
        if !base.try_exists()? {
            continue;
        }
        ensure!(base.symlink_metadata()?.is_dir(), "备份数据目录无效");
        let walker = WalkDir::new(&base)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                !e.file_name().to_string_lossy().starts_with('.')
                    && (folder != "workspaces" || e.depth() != 2 || e.file_name() == "models")
            });
        for entry in walker {
            let e = entry?;
            ensure!(!e.file_type().is_symlink(), "备份目录含链接");
            if !e.file_type().is_file() {
                continue;
            }
            let raw = e.path().strip_prefix(root)?;
            if keep(&raw.to_string_lossy().replace('\\', "/")) {
                names.push(relative(raw)?);
            }
        }
    }
    Ok(names)
}

pub(super) async fn snapshot(
    root: &Path,
    output: &Path,
    accounts: bool,
    original: Option<&Backup>,
) -> Result<Backup> {
    let stage = output_stage(root, output, false)?;
    let data = stage.path().join("data");
    fs::create_dir(&data)?;
    let mut files = BTreeMap::new();
    let names = if let Some(old) = original {
        // Use only the verified manifest during the first upgrade from v1/v2.
        // Preserve its times and account bytes so a receipt survives a restart.
        old.files.keys().filter(|k| keep(k)).cloned().collect()
    } else {
        let mut names = selected(root)?;
        if accounts {
            names.push(ACCOUNTS.to_owned());
        }
        names
    };
    for name in names {
        ensure!(safe(&name) && keep(&name), "无效升级备份路径");
        let src = root.join(&name);
        let dst = data.join(&name);
        ensure!(src.symlink_metadata()?.is_file(), "不允许备份非普通文件");
        fs::create_dir_all(dst.parent().context("无效目标目录")?)?;
        if name == ACCOUNTS && original.is_none() {
            copy_accounts(root, &data).await?;
        } else if original.is_none() && database_path(&name) {
            copy_db(&src, &dst).await?;
        } else {
            copy_synced(&src, &dst)?;
            if let Some(old) = original {
                ensure!(
                    hash_file(&dst)? == old.files[&name].sha256,
                    "待迁移备份文件已改变"
                );
            }
        }
        if name == APP {
            clean(&dst).await?;
        } else if name.starts_with("execution/") {
            super::journal::project(&dst).await?;
        }
        files.insert(
            name.clone(),
            FileInfo {
                bytes: dst.metadata()?.len(),
                sha256: hash_file(&dst)?,
                database: database_path(&name),
            },
        );
    }
    if accounts {
        ensure!(files.contains_key(ACCOUNTS), "升级备份缺少账号");
    }
    let manifest = Backup {
        format: FORMAT.into(),
        files,
        engine_version: original
            .map(|b| b.engine_version.clone())
            .unwrap_or_else(|| crate::ENGINE_VERSION.into()),
        created: original
            .map(|b| b.created)
            .unwrap_or(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64),
    };
    super::publish(stage, output, manifest).await
}
