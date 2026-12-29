//! Validate the manifest, then cross-check workspace and ledger references.
use super::{
    ACCOUNTS, Backup, FORMAT, MANIFEST, allowed, compact, database_path, hash_file, integrity,
    open, read_json, safe,
};
use anyhow::{Context, Result, ensure};
use sqlx::Connection;
use std::{collections::HashSet, fs, path::Path};

pub(super) fn manifest(source: &Path) -> Result<Backup> {
    let path = source.join(MANIFEST);
    ensure!(
        source.symlink_metadata()?.is_dir()
            && path.symlink_metadata()?.is_file()
            && source.join("backup.sha256").symlink_metadata()?.is_file(),
        "备份或清单路径无效"
    );
    ensure!(
        fs::read_to_string(source.join("backup.sha256"))?.trim() == hash_file(&path)?,
        "备份清单校验失败"
    );
    let backup: Backup = read_json(&path)?;
    ensure!(
        (backup.format == FORMAT || backup.is_compact()) && !backup.files.is_empty(),
        "备份版本或文件清单错误"
    );
    Ok(backup)
}

pub async fn verify(source: &Path) -> Result<Backup> {
    let backup = manifest(source)?;
    let root = source.join("data");
    ensure!(root.symlink_metadata()?.is_dir(), "备份数据目录不得为链接");
    let mut seen = HashSet::new();
    for (rel, info) in &backup.files {
        ensure!(
            safe(rel)
                && allowed(rel)
                && (!backup.is_compact() || compact::keep(rel))
                && (!backup.summary_only() || super::summary::keep(rel))
                && seen.insert(rel.to_ascii_lowercase())
                && info.database == database_path(rel),
            "无效备份路径 {rel}"
        );
        let mut p = root.clone();
        for part in rel.split('/') {
            p.push(part);
            ensure!(!p.symlink_metadata()?.is_symlink(), "备份文件不得包含链接");
        }
        ensure!(
            p.is_file() && p.metadata()?.len() == info.bytes && hash_file(&p)? == info.sha256,
            "备份文件校验失败 {rel}"
        );
        if info.database {
            integrity(&p).await?;
            if backup.summary_only() && rel.starts_with("execution/") {
                super::journal::check(&p).await?;
            }
        }
    }
    if backup.summary_only() {
        for entry in walkdir::WalkDir::new(&root).follow_links(false) {
            let e = entry?;
            if e.file_type().is_dir() {
                continue;
            }
            let name = super::relative(e.path().strip_prefix(&root)?)?;
            ensure!(
                e.file_type().is_file() && backup.files.contains_key(&name),
                "回测汇总备份含清单外文件"
            );
        }
    }
    verify_references(&root, &backup).await?;
    Ok(backup)
}

fn has_archive(backup: &Backup, ws: &str, data: &str) -> bool {
    backup
        .files
        .contains_key(&format!("workspaces/{ws}/inputs/{data}/bars.parquet"))
        || backup
            .files
            .contains_key(&format!("market/parquet/{data}/bars.parquet"))
}

fn has_calibrated(backup: &Backup, workspace: &str, archive: &str) -> bool {
    backup.files.contains_key(&format!(
        "workspaces/{workspace}/signals/{archive}/manifest.json"
    ))
}

/// Checksums catch changed bytes. These checks catch *missing* inputs, reports
/// or ledgers that were already missing before a backup was attempted.
pub(super) async fn verify_references(root: &Path, backup: &Backup) -> Result<()> {
    let files = &backup.files;
    let compact = backup.is_compact();
    ensure!(
        !compact || files.contains_key("app.sqlite3"),
        "精简备份缺少工作区数据库"
    );
    for key in files.keys() {
        if let ["workspaces", workspace, "signals", archive, file] =
            key.split('/').collect::<Vec<_>>().as_slice()
        {
            let folder = format!("workspaces/{workspace}/signals/{archive}");
            ensure!(
                has_calibrated(backup, workspace, archive),
                "校准行情缺少清单 {folder}"
            );
            if *file == "manifest.json" {
                if compact {
                    let expected =
                        crate::backtest::calibrated::decision_hash(&root.join(&folder), archive)?;
                    ensure!(
                        files
                            .get(&format!("{folder}/signals.json"))
                            .is_some_and(|info| info.sha256 == expected),
                        "策略信号缺失或指纹不符 {folder}"
                    );
                    continue;
                }
                ensure!(
                    files.contains_key(&format!("{folder}/bars.index")),
                    "校准行情缺少图表索引 {folder}"
                );
                for (name, expected) in
                    crate::backtest::calibrated::bundle_hashes(&root.join(&folder), archive)?
                {
                    ensure!(
                        files
                            .get(&format!("{folder}/{name}"))
                            .is_some_and(|info| info.sha256 == expected),
                        "校准数据缺失或指纹不符 {folder}/{name}"
                    );
                }
            }
        } else if let Some(folder) = key.strip_suffix("/bars.parquet") {
            ensure!(
                files.contains_key(&format!("{folder}/manifest.json")),
                "行情缺少清单 {folder}"
            );
        } else if key.ends_with("/manifest.json")
            && (key.starts_with("market/parquet/") || key.split('/').nth(2) == Some("inputs"))
        {
            let folder = key.trim_end_matches("/manifest.json");
            let archive: crate::market::archive::Archive = read_json(&root.join(key))?;
            ensure!(
                folder.rsplit('/').next() == Some(archive.id.as_str())
                    && files
                        .get(&format!("{folder}/bars.parquet"))
                        .is_some_and(|p| p.sha256 == archive.sha256),
                "行情归档和清单不一致 {folder}"
            );
        }
    }
    if !files.contains_key("app.sqlite3") {
        ensure!(
            !files.keys().any(|name| name == ACCOUNTS
                || name.starts_with("execution/")
                || name.starts_with("workspaces/")),
            "缺少工作区数据库"
        );
        return Ok(());
    }
    let mut conn = open(&root.join("app.sqlite3"), true).await?;
    if compact {
        compact::ensure_idle(&mut conn).await?;
    }
    if files.contains_key(ACCOUNTS) {
        let mut auth = open(&root.join(ACCOUNTS), true).await?;
        let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
            .fetch_one(&mut auth)
            .await?;
        ensure!(sessions == 0, "备份不得包含登录会话");
        let owners: Vec<String> = sqlx::query_scalar("SELECT workspace FROM accounts")
            .fetch_all(&mut auth)
            .await?;
        auth.close().await?;
        let existing: HashSet<String> = sqlx::query_scalar("SELECT id FROM workspaces")
            .fetch_all(&mut conn)
            .await?
            .into_iter()
            .collect();
        ensure!(
            owners.iter().all(|w| existing.contains(w)),
            "备份缺少账号所属工作区"
        );
    }
    let accounts: Vec<(String, String, String)> =
        sqlx::query_as("SELECT exchange,environment,account FROM execution_accounts")
            .fetch_all(&mut conn)
            .await?;
    for (exchange, env, id) in accounts {
        ensure!(
            files.contains_key(&format!("execution/{exchange}/{env}/{id}/ledger.sqlite3")),
            "缺少账户模拟账本"
        );
    }
    if backup.summary_only() {
        super::summary::check(&mut conn).await?;
        conn.close().await?;
        return Ok(());
    }
    let archived = super::summary::archived(&mut conn).await?;
    let inputs: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT workspace, asset, json_extract(content, '$.data.archive') FROM versions
         WHERE kind='strategy' AND json_extract(content, '$.format')=?
         AND json_extract(content, '$.data.archive') IS NOT NULL",
    )
    .bind(crate::config::JOB_FORMAT)
    .fetch_all(&mut conn)
    .await?;
    for (ws, asset, data) in inputs {
        ensure!(
            compact || has_archive(backup, &ws, &data),
            "保存的策略版本缺少行情归档 {asset}"
        );
    }
    // Older releases have no direct launches. A restarted paper ledger
    // needs its activation prefix even though there is no research report.
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='desk_direct')",
    )
    .fetch_one(&mut conn)
    .await?
    {
        let launches: Vec<(String,String,String)>=sqlx::query_as("SELECT workspace,id,json_extract(initial_job,'$.data.archive') FROM desk_direct WHERE initial_job IS NOT NULL")
            .fetch_all(&mut conn).await?;
        for (ws, id, data) in launches {
            ensure!(
                compact || has_archive(backup, &ws, &data),
                "直接运行缺少预热行情 {id}"
            );
        }
    }
    let jobs: Vec<(String, String, String, Option<String>, String)> =
        sqlx::query_as("SELECT workspace,id,snapshot_sha256,attempt,status FROM jobs")
            .fetch_all(&mut conn)
            .await?;
    let pending = super::pending_markets(&mut conn).await?;
    conn.close().await?;
    for (ws, id, sha, attempt, status) in jobs {
        if archived.contains(&id) {
            ensure!(
                attempt.is_none()
                    && matches!(status.as_str(), "completed" | "cancelled" | "failed"),
                "已归档的回测状态异常"
            );
            continue;
        }
        if let Some(p) = pending.get(&id) {
            let available = match &p.input {
                super::PendingInput::RequestOnly => true,
                super::PendingInput::Market(id) => compact || has_archive(backup, &ws, id),
                super::PendingInput::Calibrated(digest) => has_calibrated(backup, &ws, digest),
            };
            ensure!(
                p.workspace == ws && available,
                "待准备任务缺少所选归档 {id}"
            );
            continue;
        }
        let dir = format!("workspaces/{ws}/runs/{id}");
        let job_name = if compact && status == "completed" {
            let name = attempt.as_deref().context("报告编号丢失")?;
            ensure!(
                !files.contains_key(&format!("{dir}/job.json")),
                "精简备份包含重复的任务输入 {id}"
            );
            format!("{dir}/attempts/{name}/job.json")
        } else {
            format!("{dir}/job.json")
        };
        ensure!(
            files.get(&job_name).is_some_and(|f| f.sha256 == sha),
            "任务输入与库内摘要不符 {id}"
        );
        let job: crate::config::Job = read_json(&root.join(&job_name))?;
        let calibrated = job.strategy.calibrated.is_some();
        if calibrated || job.data.ordered.is_some() {
            if calibrated {
                crate::backtest::calibrated::validate(&job)?;
            } else {
                job.compile()?;
            }
            ensure!(
                job.data
                    .archive
                    .as_ref()
                    .is_some_and(|data| has_calibrated(backup, &ws, data)),
                "任务缺少匹配的校准归档 {id}"
            );
        } else if let Some(data) = job.data.archive {
            ensure!(
                compact || has_archive(backup, &ws, &data),
                "任务缺少行情归档 {id}"
            );
        }
        if status == "completed" {
            let attempt = attempt.context("报告编号丢失")?;
            let path = format!("{dir}/attempts/{attempt}");
            ensure!(
                files.contains_key(&format!("{path}/manifest.json")),
                "缺少已完成的报告 {id}"
            );
            let manifest = crate::backtest::verify(&root.join(&path))?;
            ensure!(
                calibrated == manifest.files.contains_key("execution.jsonl"),
                "执行流水与任务类型不匹配 {id}"
            );
            ensure!(
                manifest
                    .files
                    .keys()
                    .all(|f| files.contains_key(&format!("{path}/{f}"))),
                "报告文件未纳入备份 {id}"
            );
            ensure!(
                manifest.files.get("job.json") == Some(&sha),
                "报告与运行快照不一致 {id}"
            );
        }
    }
    Ok(())
}
