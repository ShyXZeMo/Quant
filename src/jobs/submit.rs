//! Input files are fully validated and staged before the short queue transaction.
use crate::{
    backtest::{
        self,
        scan::{self, Grid, Parameters},
    },
    config::{JOB_FORMAT, Job},
    domain::fingerprint,
    storage::{Staging, Store, hash_file, write_json},
    strategy::{Inspection, Strategy},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use std::path::PathBuf;
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub job: Job,
    #[serde(default)]
    pub source_revision: Option<i64>,
    #[serde(default)]
    pub resume_from: Option<String>,
}

pub(crate) struct RunRecord {
    pub key: String,
    pub source: String,
    pub metadata: String,
}

struct Snapshot {
    stage: Staging,
    id: String,
    hash: String,
    parameters: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scan {
    pub job: Job,
    pub grid: Grid,
}

#[derive(Serialize)]
pub struct Batch {
    pub batch: Option<String>,
    pub ids: Vec<String>,
}

fn prepare(
    mut job: Job,
    runs: PathBuf,
    archives: PathBuf,
    points: Vec<Parameters>,
) -> Result<(String, i64, Vec<Snapshot>)> {
    job.compile()?;
    let (total, _) = backtest::source(&job, &archives)?;
    ensure!(total > 0, "缺少输入行情");
    let mut snapshots = Vec::with_capacity(points.len());
    let mut bytes = 0u64;
    for parameters in points {
        if !parameters.is_empty() {
            scan::apply(&mut job, &parameters)?;
            job.compile()?;
        }
        let id = Uuid::new_v4().simple().to_string();
        let stage = Staging::new(&runs.join(&id))?;
        let file = stage.path().join("job.json");
        write_json(&file, &job)?;
        bytes += file.metadata()?.len();
        ensure!(
            bytes <= 128 * 1024 * 1024,
            "本批快照超过 128 MiB，请先归档行情再提交"
        );
        snapshots.push(Snapshot {
            stage,
            id,
            hash: hash_file(&file)?,
            parameters: (!parameters.is_empty())
                .then(|| serde_json::to_string(&parameters))
                .transpose()?,
        });
    }
    Ok((job.strategy.name, total as i64, snapshots))
}

impl Store {
    /// The editor and publication path must verify the same workspace-scoped tape.
    pub async fn inspect_job(&self, access: &Access, job: Job) -> Result<Inspection> {
        self.check_basis(access, &job).await?;
        let root = self.archive_root(&access.workspace, job.data.archive.as_deref())?;
        tokio::task::spawn_blocking(move || {
            let plan = job.compile()?;
            if let Some(id) = &job.data.archive {
                ensure!(
                    root.join(id).is_dir(),
                    "当前工作区缺少此行情归档，请在第一步重新选择"
                );
                let (count, _) = backtest::source(&job, &root)?;
                ensure!(count > 0, "缺少输入行情");
            }
            Ok(plan.inspect())
        })
        .await?
    }

    pub async fn submit(&self, access: &Access, submission: Submission) -> Result<String> {
        ensure!(access.can_write(), "工作区只读");
        let Submission {
            job,
            source_revision,
            resume_from,
        } = submission;
        if let Some(rev) = source_revision {
            let original = self
                .document(access, "strategy", &job.strategy.id, false, Some(rev))
                .await?
                .context("已保存策略版本不存在")?;
            let matches = if original.content["format"] == JOB_FORMAT {
                let saved: Job = serde_json::from_value(original.content)?;
                fingerprint(&saved)? == fingerprint(&job)?
            } else {
                let saved: Strategy = serde_json::from_value(original.content)?;
                fingerprint(&saved)? == fingerprint(&job.strategy)?
            };
            ensure!(matches, "运行输入与绑定版本不一致");
        }
        if let Some(prior) = &resume_from {
            ensure!(
                self.report_path(access, prior).await?.is_some(),
                "续算报告不可用"
            );
        }
        let result = self
            .enqueue(access, job, source_revision, resume_from, None, None)
            .await?;
        result.ids.into_iter().next().context("任务未入队")
    }

    pub async fn scan(&self, access: &Access, scan: Scan) -> Result<Batch> {
        ensure!(access.can_write(), "工作区只读");
        self.enqueue(access, scan.job, None, None, Some(scan.grid), None)
            .await
    }

    pub(crate) async fn submit_research(
        &self,
        a: &Access,
        job: Job,
        record: RunRecord,
    ) -> Result<String> {
        ensure!(a.can_write(), "工作区只读");
        self.enqueue(a, job, None, None, None, Some(record))
            .await?
            .ids
            .into_iter()
            .next()
            .context("研究任务未入队")
    }

    async fn enqueue(
        &self,
        access: &Access,
        job: Job,
        revision: Option<i64>,
        resume: Option<String>,
        grid: Option<Grid>,
        record: Option<RunRecord>,
    ) -> Result<Batch> {
        self.check_basis(access, &job).await?;
        let batch = grid.as_ref().map(|_| Uuid::new_v4().simple().to_string());
        let points = match grid {
            Some(grid) => grid.combinations(16)?,
            None => vec![Parameters::new()],
        };
        let runs = self.runs(&access.workspace);
        let archives = self.archive_root(&access.workspace, job.data.archive.as_deref())?;
        let base = runs.clone();
        let (name, total, snapshots) =
            tokio::task::spawn_blocking(move || prepare(job, base, archives, points)).await??;
        let _guard = self.write_guard()?;
        let mut tx = self.app.begin_with("BEGIN IMMEDIATE").await?;
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jobs WHERE workspace=? AND status IN ('queued','running')",
        )
        .bind(&access.workspace)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            n + snapshots.len() as i64 <= 32,
            "每个工作区最多 32 个等待或运行中的任务"
        );
        let mut ids = Vec::with_capacity(snapshots.len());
        for snapshot in &snapshots {
            sqlx::query("INSERT INTO jobs(id,workspace,name,snapshot_sha256,source_revision,resume_from,status,total,batch,parameters)
                VALUES(?,?,?,?,?,?,'queued',?,?,?)")
                .bind(&snapshot.id).bind(&access.workspace).bind(&name).bind(&snapshot.hash)
                .bind(revision).bind(&resume).bind(total).bind(&batch).bind(&snapshot.parameters)
                .execute(&mut *tx).await?;
            if let Some(r) = &record {
                sqlx::query("INSERT INTO desk_runs(job_id,workspace,request_key,source,metadata) VALUES(?,?,?,?,?)")
                    .bind(&snapshot.id).bind(&access.workspace).bind(&r.key).bind(&r.source).bind(&r.metadata)
                    .execute(&mut *tx).await?;
            }
            ids.push(snapshot.id.clone());
        }
        for snapshot in snapshots {
            snapshot.stage.publish(&runs.join(&snapshot.id))?;
        }
        tx.commit().await?;
        Ok(Batch { batch, ids })
    }
}
