//! Durable dispatch; CPU-bound work runs on a blocking pool outside HTTP handlers.
mod history;
mod preview;
mod queue;
mod research;
mod submit;
pub use queue::{JobRow, Lease, MarketProgress};
pub(crate) use research::{Preparation, Reservation};
pub(crate) use submit::RunRecord;
pub use submit::{Batch, Scan, Submission};

use crate::{
    backtest::{self, Summary},
    config::Job,
    storage::Store,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::time::{interval, sleep};

async fn load_snapshot(dir: std::path::PathBuf, expected: String) -> Result<Job> {
    use sha2::{Digest, Sha256};
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(dir.join("job.json"))?;
        ensure!(
            hex::encode(Sha256::digest(&bytes)) == expected,
            "运行快照校验不通过"
        );
        crate::domain::decode(&bytes)
    })
    .await?
}

impl Store {
    pub(crate) async fn job_snapshot(&self, a: &Access, id: &str) -> Result<Job> {
        let expected = sqlx::query_scalar(
            "SELECT snapshot_sha256 FROM jobs WHERE workspace=? AND id=?
                 AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=jobs.id)",
        )
        .bind(&a.workspace)
        .bind(id)
        .fetch_optional(&self.app)
        .await?
        .context("找不到回测快照。如果已从汇总备份还原，请重新回测")?;
        load_snapshot(self.runs(&a.workspace).join(id), expected).await
    }
}

async fn execute(store: &Store, lease: &Lease) -> Result<Summary> {
    let report = Preparation::default();
    let job = match research::materialize(store, lease, report.clone()).await? {
        Some(job) => job,
        None => load_snapshot(lease.path(store), lease.snapshot_sha256.clone()).await?,
    };
    let root = if job.strategy.calibrated.is_some() || job.data.ordered.is_some() {
        crate::workbench::calibrated::root(store, &lease.workspace)
    } else {
        store.archive_root(&lease.workspace, job.data.archive.as_deref())?
    };
    let output = lease.output(store);
    let access = Access {
        workspace: lease.workspace.clone(),
        role: "viewer".into(),
    };
    let prior = if let Some(id) = &lease.resume_from {
        Some(
            store
                .report_path(&access, id)
                .await?
                .context("续算报告已不可用")?,
        )
    } else {
        None
    };

    let export = crate::workbench::follow::export::get(store, lease).await?;
    let progress = Arc::new(AtomicU64::new(0));
    let monitor = report.clone();
    let running = Arc::new(AtomicBool::new(true));
    let (keep, done) = (running.clone(), progress.clone());
    let mut engine = tokio::task::spawn_blocking(move || {
        let tick = |n| {
            ensure!(keep.load(Ordering::Acquire), "任务已取消或被重新领取");
            done.store(n, Ordering::Relaxed);
            Ok(())
        };
        if let Some(pinned) = export {
            pinned.publish(job.with_signals(&root)?.as_ref(), &output, tick)
        } else {
            let mut view = preview::Snapshot::new(&job);
            let mut last = None;
            backtest::run_observed(
                &job,
                &root,
                &output,
                prior.as_deref(),
                |n, _| tick(n),
                &mut |point, stats| {
                    if job.data.trade_from.is_none_or(|start| point.ts <= start) {
                        return;
                    }
                    view.observe(point, stats);
                    if last.is_none_or(|at: std::time::Instant| {
                        at.elapsed() >= Duration::from_millis(400)
                    }) {
                        monitor.change(|v| v.running = Some(view.clone()));
                        last = Some(std::time::Instant::now());
                    }
                },
            )
        }
    });
    let mut timer = interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            result=&mut engine=>return result?,
            _=timer.tick()=>{
                match store.renew(lease,progress.load(Ordering::Relaxed)).await {
                    Ok(true)=>{
                        if let Some(view)=report.snapshot().preview
                            && let Err(e)=preview::publish(store,lease,&view).await
                        {
                            eprintln!("暂时无法更新回测预览 {e}");
                        }
                    },
                    Ok(false)=>{
                        running.store(false,Ordering::Release);
                        let _=engine.await;
                        anyhow::bail!("任务已取消或租约过期");
                    }
                    Err(e)=>eprintln!("续租暂不可用 {e}"),
                }
            }
        }
    }
}

async fn queued(store: &Store) -> Result<bool> {
    let Some(lease) = store.claim().await? else {
        return Ok(false);
    };
    let result = execute(store, &lease).await;
    store.finish(&lease, result).await?;
    Ok(true)
}

pub async fn once(store: &Store) -> Result<bool> {
    if queued(store).await? {
        return Ok(true);
    }
    crate::workbench::follow::once(store, chrono::Utc::now().timestamp()).await
}

pub async fn worker(store: Store) {
    // A multi-year initial backtest must not block an existing subscription.
    tokio::join!(
        Box::pin(queue_loop(store.clone())),
        Box::pin(crate::workbench::calibration::worker(store.clone())),
        Box::pin(crate::workbench::follow::worker(store))
    );
}

async fn queue_loop(store: Store) {
    loop {
        match queued(&store).await {
            Ok(false) => sleep(Duration::from_millis(700)).await,
            Err(e) => {
                eprintln!("后台任务 {e:#}");
                sleep(Duration::from_secs(2)).await;
            }
            Ok(true) => {}
        }
    }
}
