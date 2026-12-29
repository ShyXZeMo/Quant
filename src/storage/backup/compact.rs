//! An idle site's recovery snapshot keeps immutable reports, decisions and
//! ledgers. Price tapes live outside the report integrity boundary. Never
//! rewrite an embedded job or a report manifest to make a smaller backup.
use super::{Backup, FileInfo};
use anyhow::{Result, ensure};
use sqlx::SqliteConnection;
use std::collections::BTreeMap;

pub(super) const FORMAT: &str = "quantxzemo.backup.compact.v2";

impl Backup {
    pub fn is_compact(&self) -> bool {
        self.format == FORMAT || self.summary_only()
    }
}

// Keep the signal decisions and their original hash manifest. Restored
// decisions are separate from the cache so a later import can atomically
// publish the original bundle again at the same content address.
pub(super) fn destination(name: &str) -> String {
    signal_path(name, "signals", "signal-records")
}

pub(super) fn source(name: &str) -> String {
    signal_path(name, "signal-records", "signals")
}

fn signal_path(name: &str, from: &str, to: &str) -> String {
    match name.split('/').collect::<Vec<_>>().as_slice() {
        [
            "workspaces",
            ws,
            folder,
            id,
            file @ ("manifest.json" | "signals.json"),
        ] if *folder == from => format!("workspaces/{ws}/{to}/{id}/{file}"),
        _ => name.to_owned(),
    }
}

pub(super) fn keep(name: &str) -> bool {
    match name.split('/').collect::<Vec<_>>().as_slice() {
        ["market.sqlite3"] | ["market", ..] | ["workspaces", _, "inputs", ..] => false,
        ["workspaces", _, "signals", _, file] => matches!(*file, "manifest.json" | "signals.json"),
        _ => true,
    }
}

pub(super) fn run_job(report_file: &str) -> Option<String> {
    match report_file.split('/').collect::<Vec<_>>().as_slice() {
        ["workspaces", ws, "runs", job, "attempts", _, "job.json"] => {
            Some(format!("workspaces/{ws}/runs/{job}/job.json"))
        }
        _ => None,
    }
}

// An old updater may still have created a full v1 snapshot during cutover.
// Project only validated immutable files. No second staging tree or live
// database reads are needed while streaming the smaller ZIP.
pub(super) fn project(original: &Backup) -> Backup {
    let mut files: BTreeMap<String, FileInfo> = original
        .files
        .iter()
        .filter(|(key, _)| keep(key))
        .map(|(key, file)| (key.clone(), file.clone()))
        .collect();
    for (key, file) in &original.files {
        if let Some(run) = run_job(key)
            && files
                .get(&run)
                .is_some_and(|copy| copy.sha256 == file.sha256)
        {
            files.remove(&run);
        }
    }
    Backup {
        format: FORMAT.into(),
        engine_version: original.engine_version.clone(),
        created: original.created,
        files,
    }
}

pub(super) async fn ensure_idle(conn: &mut SqliteConnection) -> Result<()> {
    // Queued jobs and active ledgers may still depend on exact input tapes.
    // A full manual snapshot remains available for these installations.
    let busy:bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE status IN ('queued','running') OR lease_until>unixepoch())
         OR EXISTS(SELECT 1 FROM desk_tasks WHERE state IN ('starting','running','reconcile'))
         OR EXISTS(SELECT 1 FROM desk_follows WHERE enabled=1 OR lease_until>unixepoch())"
    ).fetch_one(conn).await?;
    ensure!(
        !busy,
        "精简备份需要任务空闲。手工备份可使用 --full 保留完整行情。"
    );
    Ok(())
}
