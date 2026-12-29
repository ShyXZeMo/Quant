//! A research request enters the ordinary durable queue before downloading
//! prices. Its lease covers both phases. A stale attempt cannot publish a job.
use super::{Lease, MarketProgress, preview};
use crate::{
    backtest,
    config::Job,
    domain::fingerprint,
    storage::{Staging, Store, hash_file, write_json},
    workbench::{replay::Research, report, tape::Source},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use std::{sync::Mutex, time::Duration};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Preparation(
    std::sync::Arc<Mutex<MarketProgress>>,
    Option<std::sync::Arc<tempfile::TempDir>>,
);
tokio::task_local! {static DOWNLOAD: Preparation;}

impl Preparation {
    pub(super) fn temporary(&self, db: &Store, access: &Access) -> Result<Self> {
        let root = db.workspace(&access.workspace).join("cache");
        std::fs::create_dir_all(&root)?;
        let temp = tempfile::Builder::new()
            .prefix(".preview-")
            .tempdir_in(root)?;
        // A tail reports into the same view. Its counts and stages must
        // stay in preview.activity, never in the official market totals.
        Ok(Self(self.0.clone(), Some(std::sync::Arc::new(temp))))
    }
    pub(crate) fn scratch(&self) -> Option<&std::path::Path> {
        self.1.as_ref().map(|dir| dir.path())
    }
    pub(super) fn change(&self, update: impl FnOnce(&mut preview::Display)) {
        update(
            self.0
                .lock()
                .unwrap()
                .preview
                .get_or_insert_with(Default::default),
        )
    }
    pub(crate) fn loaded(&self, start: i64) {
        if self.scratch().is_none() {
            self.change(|v| v.loaded_from = Some(start.min(v.loaded_from.unwrap_or(start))));
        }
    }
    pub(crate) fn transfer(symbol: &str, month: &str, received: u64, total: u64) {
        let _ = DOWNLOAD.try_with(|p| {
            p.change(|v| {
                v.transfer = (total > 0).then(|| preview::Transfer {
                    symbol: symbol.to_owned(),
                    month: month.to_owned(),
                    received,
                    total,
                });
            })
        });
    }
    pub(crate) fn phase(&self, phase: &str) {
        if self.scratch().is_some() {
            if phase == "writing" {
                self.activity("校验撮合数据", 0, 0);
            }
            return;
        }
        let mut p = self.0.lock().unwrap();
        p.phase = Some(phase.into());
        if phase == "writing"
            && let Some(view) = p.preview.as_mut()
        {
            view.activity = None;
        }
    }
    pub(crate) fn activity(&self, label: &'static str, done: u64, total: u64) {
        self.change(|v| {
            v.activity = Some(preview::Activity {
                label: label.into(),
                done,
                total,
            })
        });
    }
    pub(super) fn matching(&self, done: u64, total: u64, trading: u64) {
        // Preparation, trading and the engine's physical input can all
        // have different lengths. Keep each numerator with its own total.
        let label = if total > trading {
            "模拟撮合（含预热）"
        } else {
            "模拟撮合"
        };
        self.activity(label, done.min(total), total);
    }
    // Calibration scans the same observations counted during the public
    // download. Report its own progress without changing the market totals.
    pub(crate) fn scanned(&self, reused: u64, fetched: u64) {
        let mut p = self.0.lock().unwrap();
        if let Some(activity) = p.preview.as_mut().and_then(|v| v.activity.as_mut()) {
            activity.done = (activity.done + reused + fetched).min(activity.total);
        } else if self.scratch().is_none() {
            p.reused += reused;
            p.fetched += fetched;
        }
    }
    pub(crate) fn add(&self, reused: u64, fetched: u64) {
        if self.scratch().is_some() {
            self.scanned(reused, fetched);
            return;
        }
        let mut p = self.0.lock().unwrap();
        p.reused += reused;
        p.fetched += fetched;
        if let Some(work) = p.preview.as_mut().and_then(|v| v.activity.as_mut()) {
            work.done = (work.done + reused + fetched).min(work.total);
        }
    }
    pub(crate) fn snapshot(&self) -> MarketProgress {
        self.0.lock().unwrap().clone()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Reservation<'a> {
    Once,
    Follow,
    Export {
        seed: &'a str,
        state: &'a [u8],
        digest: &'a str,
    },
}

impl Store {
    pub(crate) async fn reserve_research(
        &self,
        access: &Access,
        run: &Research,
        reuse: bool,
    ) -> Result<String> {
        self.reserve_run(access, run, reuse, Reservation::Once)
            .await
    }

    pub(crate) async fn reserve_run(
        &self,
        access: &Access,
        run: &Research,
        reuse: bool,
        purpose: Reservation<'_>,
    ) -> Result<String> {
        let entries = self
            .reserve_group(access, std::slice::from_ref(run), reuse, purpose)
            .await?;
        Ok(entries.into_iter().next().unwrap().0)
    }

    /// Resolve/compile before taking the writer lock. A batch either reserves
    /// every variant in order or rolls back, including on a full queue.
    pub(crate) async fn reserve_group(
        &self,
        access: &Access,
        runs: &[Research],
        reuse: bool,
        purpose: Reservation<'_>,
    ) -> Result<Vec<(String, bool)>> {
        ensure!(access.can_write(), "工作区只读");
        ensure!((1..=32).contains(&runs.len()), "一次可提交 1 至 32 个回测");
        ensure!(
            runs.len() == 1 || matches!(purpose, Reservation::Once),
            "该操作只接受单个任务"
        );
        let entries = runs
            .iter()
            .map(|run| Entry::new(run, self, &access.workspace))
            .collect::<Result<Vec<_>>>()?;
        let _guard = self.write_guard()?;
        let mut tx = self.app.begin_with("BEGIN IMMEDIATE").await?;
        let mut reply = Vec::with_capacity(entries.len());
        for entry in entries {
            reply.push(reserve(&mut tx, access, entry, reuse, purpose).await?);
        }
        tx.commit().await?;
        Ok(reply)
    }
}

struct Entry<'a> {
    run: &'a Research,
    name: String,
    key: String,
    metadata: String,
    digest: String,
}

impl<'a> Entry<'a> {
    fn new(run: &'a Research, db: &Store, workspace: &str) -> Result<Self> {
        let name = if crate::workbench::calibration::selected(&run.profile) {
            crate::workbench::calibration::compile(&run.profile)?
                .plan
                .strategy
                .name
        } else if let Some(job) = run.calibrated_job()? {
            let digest = job.data.archive.context("缺少校准归档指纹")?;
            let folder = crate::workbench::calibrated::root(db, workspace).join(digest);
            ensure!(
                backtest::calibrated::bundle_ready(&folder),
                "当前工作区未导入匹配的校准归档"
            );
            job.strategy.name
        } else {
            run.compile()?.0.strategy.name
        };
        let metadata = serde_json::to_string(run)?;
        Ok(Self {
            run,
            name,
            key: run.key()?,
            digest: fingerprint(&metadata)?,
            metadata,
        })
    }
}

async fn reserve(
    connection: &mut sqlx::SqliteConnection,
    access: &Access,
    entry: Entry<'_>,
    reuse: bool,
    purpose: Reservation<'_>,
) -> Result<(String, bool)> {
    let run = entry.run;
    // Recheck here even if the request handler already tried a lookup.
    let export = match purpose {
        Reservation::Export { seed, .. } => Some(seed),
        _ => None,
    };
    let existing: Option<String> = sqlx::query_scalar(
            "SELECT j.id FROM jobs j JOIN desk_runs d ON d.job_id=j.id AND d.workspace=j.workspace
             LEFT JOIN desk_follows f ON f.seed=j.id
             WHERE j.workspace=? AND d.request_key=? AND d.hidden=0
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)
             AND (j.status IN ('queued','running') OR (? AND j.status='completed'))
             AND (?4 IS NULL OR EXISTS (SELECT 1 FROM desk_follow_exports e WHERE e.job_id=j.id AND e.seed=?4))
             ORDER BY CASE WHEN ?5 THEN coalesce(f.enabled,-1) ELSE 0 END DESC,
                      j.created DESC, j.rowid DESC LIMIT 1",
        )
        .bind(&access.workspace)
        .bind(&entry.key)
        .bind(reuse)
        .bind(export)
        .bind(matches!(purpose,Reservation::Follow))
        .fetch_optional(&mut *connection)
        .await?;
    let created = existing.is_none();
    let id = if let Some(id) = existing {
        id
    } else {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jobs WHERE workspace=? AND status IN ('queued','running')",
        )
        .bind(&access.workspace)
        .fetch_one(&mut *connection)
        .await?;
        ensure!(n < 32, "每个工作区最多 32 个等待或运行中的任务");
        let id = Uuid::new_v4().simple().to_string();
        let total = (run.until - run.from) / i64::from(run.sample_seconds);
        sqlx::query(
                "INSERT INTO jobs(id,workspace,name,snapshot_sha256,status,total) VALUES(?,?,?,?,'queued',?)",
            )
            .bind(&id)
            .bind(&access.workspace)
            .bind(&entry.name)
            .bind(&entry.digest)
            .bind(total)
            .execute(&mut *connection)
            .await?;
        sqlx::query(
            "INSERT INTO desk_runs(job_id,workspace,request_key,source,metadata) VALUES(?,?,?,?,?)",
        )
        .bind(&id)
        .bind(&access.workspace)
        .bind(&entry.key)
        .bind(&run.source)
        .bind(&entry.metadata)
        .execute(&mut *connection)
        .await?;
        sqlx::query("INSERT INTO desk_market_jobs(job_id,phase) VALUES(?,'waiting')")
            .bind(&id)
            .execute(&mut *connection)
            .await?;
        id
    };
    match purpose {
        Reservation::Once => (),
        Reservation::Follow => {
            ensure!(
                matches!(run.source.as_str(), "sample" | "public"),
                "固定归档不支持自动回测"
            );
            let active: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM desk_follows WHERE workspace=? AND enabled=1 AND seed<>?",
            )
            .bind(&access.workspace)
            .bind(&id)
            .fetch_one(&mut *connection)
            .await?;
            ensure!(active < 32, "每个工作区最多同时开启 32 个自动回测");
            sqlx::query(
                    "INSERT INTO desk_follows(seed,workspace,cursor,step,next_at)
                     VALUES(?,?,?,?,?) ON CONFLICT(seed) DO UPDATE SET enabled=1,updated=unixepoch(),
                     next_at=0,failures=0,error=NULL
                     WHERE desk_follows.enabled=0 AND desk_follows.workspace=excluded.workspace",
                )
                .bind(&id)
                .bind(&access.workspace)
                .bind(run.until)
                .bind(run.sample_seconds)
                .bind(run.until + i64::from(run.sample_seconds) + crate::workbench::follow::PUBLISH_DELAY)
                .execute(&mut *connection)
                .await?;
        }
        Reservation::Export {
            seed,
            state,
            digest,
        } => {
            // A pre-existing normal report must never be converted to an export.
            if created {
                let written = sqlx::query(
                        "INSERT INTO desk_follow_exports(job_id,seed,state,state_hash)
                         SELECT ?,f.seed,?,? FROM desk_follows f
                         JOIN desk_runs d ON d.job_id=f.seed
                         WHERE f.workspace=? AND f.seed=? AND f.cursor>=? AND f.state IS NOT NULL AND d.hidden=0",
                    )
                    .bind(&id)
                    .bind(state)
                    .bind(digest)
                    .bind(&access.workspace)
                    .bind(seed)
                    .bind(run.until)
                    .execute(&mut *connection)
                    .await?;
                ensure!(
                    written.rows_affected() == 1,
                    "自动回测已不可用，无法保存报告"
                );
            }
        }
    }
    Ok((id, created))
}

pub(super) async fn heartbeat(db: &Store, lease: &Lease, p: MarketProgress) -> Result<bool> {
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let renewed = sqlx::query(
        "UPDATE jobs SET lease_until=unixepoch()+30 WHERE id=? AND attempt=?
        AND status='running' AND lease_until>unixepoch()",
    )
    .bind(&lease.id)
    .bind(&lease.attempt)
    .execute(&mut *tx)
    .await?;
    if renewed.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query("UPDATE desk_market_jobs SET phase=?,reused=?,fetched=? WHERE job_id=? AND phase IS NOT NULL")
        .bind(p.phase).bind(p.reused as i64).bind(p.fetched as i64).bind(&lease.id).execute(&mut *tx).await?;
    if let Some(view) = p.preview {
        preview::save(&mut tx, lease, &view).await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn materialize(
    db: &Store,
    lease: &Lease,
    progress: Preparation,
) -> Result<Option<Job>> {
    let raw:Option<String>=sqlx::query_scalar("SELECT d.metadata FROM desk_market_jobs m
        JOIN desk_runs d ON d.job_id=m.job_id WHERE d.workspace=? AND m.job_id=? AND m.phase IS NOT NULL")
        .bind(&lease.workspace).bind(&lease.id).fetch_optional(&db.app).await?;
    let Some(raw) = raw else { return Ok(None) };
    ensure!(
        fingerprint(&raw)? == lease.snapshot_sha256,
        "待准备任务的输入校验失败"
    );
    let run = report::decode(&raw)?;
    let access = Access {
        workspace: lease.workspace.clone(),
        role: "editor".into(),
    };
    progress.phase("checking");
    let prepare = async {
        Box::pin(preview::prepare(db, &access, lease, &run, &progress)).await?;
        let (job, tape_hash) = if run.binance_daily() {
            (run.prepare_daily(db, &access, &progress).await?, None)
        } else if run.trade_archive().is_some() {
            let basis = run.research_basis(db, &access, &run.compile()?.0).await?;
            let (store, ws, snapshot, tracker) = (
                db.clone(),
                lease.workspace.clone(),
                run.clone(),
                progress.clone(),
            );
            let job = tokio::task::spawn_blocking(move || {
                crate::workbench::calibration::tape::prepare(
                    &store, &ws, &snapshot, &tracker, basis,
                )
            })
            .await??;
            (job, None)
        } else if crate::workbench::calibration::selected(&run.profile) {
            (
                crate::workbench::calibration::prepare(db, &lease.workspace, &run, &progress)
                    .await?,
                None,
            )
        } else if let Some(job) = run.calibrated_job()? {
            let id = job.data.archive.as_ref().context("未指定校准归档")?;
            let root = crate::workbench::calibrated::root(db, &lease.workspace);
            ensure!(
                root.join(id).join("manifest.json").is_file(),
                "当前工作区缺少匹配的校准数据，请导入本机归档"
            );
            (job, None)
        } else if let Some(export) = crate::workbench::follow::export::get(db, lease).await? {
            let (job, digest) = export.freeze(&lease.workspace, &progress).await?;
            (job, Some(digest))
        } else {
            let source = Source::open(db, &access, &run.source)?;
            (
                run.prepare_tracked(db, &access, source, &progress).await?,
                None,
            )
        };
        db.check_basis(&access, &job).await?;
        progress.phase("writing");
        let path = lease.path(db);
        let archives = db.archive_root(&lease.workspace, job.data.archive.as_deref())?;
        tokio::task::spawn_blocking(move || -> Result<_> {
            let total = if job.strategy.calibrated.is_some() {
                backtest::calibrated::validate(&job)?
            } else if let Some(clock) = job.data.ordered {
                job.compile()?;
                ((clock.until - job.data.trade_from.context("缺少逐笔回测起点")?)
                    / i64::from(job.data.interval_secs)) as u64
            } else {
                job.compile()?;
                backtest::source(&job, &archives)?.0
            };
            ensure!(total > 0, "回测输入缺少行情");
            // A crash after rename but before transaction commit may leave an
            // orphan. Only adopt it if it exactly matches this prepared input.
            let stage = Staging::new(&path.with_file_name(format!(".prepare-{}", Uuid::new_v4())))?;
            let file = stage.path().join("job.json");
            write_json(&file, &job)?;
            ensure!(
                file.metadata()?.len() <= 128 * 1024 * 1024,
                "任务快照超过 128 MiB"
            );
            let sha = hash_file(&file)?;
            if path.try_exists()? {
                ensure!(
                    hash_file(&path.join("job.json"))? == sha,
                    "未提交的任务快照与本次输入不一致"
                );
                return Ok((job, None, sha, total, tape_hash));
            }
            Ok((job, Some(stage), sha, total, tape_hash))
        })
        .await?
    };
    // The queued task owns the whole preparation pipeline. Keep the
    // lease loop small even on workers with a default Windows stack.
    let mut prepare = Box::pin(DOWNLOAD.scope(progress.clone(), prepare));
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (job, stage, sha, total, tape_hash) = loop {
        tokio::select! {
            result=&mut prepare=>break result?,
            _=timer.tick()=>{
                match heartbeat(db,lease,progress.snapshot()).await {
                    Ok(true)=>{},
                    Ok(false)=>anyhow::bail!("行情准备已撤销或租约失效"),
                    Err(e)=>eprintln!("行情准备续租暂不可用 {e}"),
                }
            }
        }
    };
    let p = progress.snapshot();
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let changed=sqlx::query("UPDATE jobs SET total=?,done=0,snapshot_sha256=?,lease_until=unixepoch()+30
        WHERE id=? AND workspace=? AND attempt=? AND status='running' AND snapshot_sha256=? AND lease_until>unixepoch()")
        .bind(total as i64).bind(&sha).bind(&lease.id).bind(&lease.workspace).bind(&lease.attempt)
        .bind(&lease.snapshot_sha256).execute(&mut *tx).await?;
    ensure!(changed.rows_affected() == 1, "行情准备已撤销或租约失效");
    if let Some(view) = &p.preview {
        preview::save(&mut tx, lease, view).await?;
    }
    sqlx::query("UPDATE desk_market_jobs SET phase=NULL,reused=?,fetched=? WHERE job_id=?")
        .bind(p.reused as i64)
        .bind(p.fetched as i64)
        .bind(&lease.id)
        .execute(&mut *tx)
        .await?;
    if let Some(hash) = tape_hash {
        sqlx::query("UPDATE desk_follow_exports SET tape_hash=? WHERE job_id=?")
            .bind(hash)
            .bind(&lease.id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(stage) = stage {
        stage.publish(&lease.path(db)).context("提交回测快照失败")?;
    }
    tx.commit().await?;
    Ok(Some(job))
}
