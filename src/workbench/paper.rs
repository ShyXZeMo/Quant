//! A launch points at a frozen strategy or a completed workspace report.
//! Durable task state is separate from the immutable report and the ledger.
use super::recovery::{self, Recovery};
use super::{
    quotes,
    replay::Research,
    report,
    tape::{self, Source},
    ticks::{CLOSE_LAG_MS, Clock, Event},
};
use crate::{
    backtest,
    config::Job,
    storage::{Store, read_json},
    trading::Trader,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::time::Duration;

#[derive(Clone, sqlx::FromRow, Serialize)]
pub struct Task {
    pub id: String,
    pub account_id: String,
    pub symbol: String,
    pub remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) isolation: Option<sqlx::types::Json<super::isolation::Slot>>,
    pub direct: bool,
    #[sqlx(rename = "source_id")]
    pub job_id: String,
    pub workspace: String,
    pub generation: i64,
    pub state: String,
    pub follow: bool,
    pub touched: i64,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_state: Option<String>,
}

/// One list for the desk, its direct-run picker and MCP. Rank before applying
/// removals so dismissing the last attempt cannot revive an older failure.
/// A retried launch may have a different snapshot, report, or revision.
#[derive(sqlx::FromRow)]
pub(crate) struct ListedTask {
    #[sqlx(flatten)]
    pub task: Task,
    pub strategy_id: Option<String>,
    pub unresolved_order: bool,
    pub recovery: Option<sqlx::types::Json<serde_json::Value>>,
    pub summary: Option<sqlx::types::Json<serde_json::Value>>,
}

pub(crate) async fn listing(db: &Store, a: &Access) -> Result<Vec<ListedTask>> {
    Ok(sqlx::query_as(
        "WITH candidates AS (
             SELECT t.rowid AS seq, t.account_id, t.symbol, t.source_id, t.touched,
                    t.state IN ('starting','running','reconcile') AS active,
                    CASE WHEN t.direct THEN json_extract(d.summary,'$.profile_id')
                         ELSE json_extract(r.metadata,'$.profile.id') END AS strategy_id
             FROM desk_tasks t
             LEFT JOIN desk_direct d ON d.id=t.direct_id AND d.workspace=t.workspace
             LEFT JOIN desk_runs r ON r.job_id=t.job_id AND r.workspace=t.workspace
             WHERE t.workspace=? AND (t.direct OR r.hidden=0)
         ), ranked AS (
             SELECT *, row_number() OVER (
                 PARTITION BY account_id, symbol, coalesce(nullif(strategy_id,''),source_id)
                 ORDER BY active DESC, touched DESC, seq DESC
             ) AS attempt FROM candidates
         )
         SELECT t.*, k.strategy_id, d.summary,
                (t.state='reconcile' AND EXISTS(SELECT 1 FROM desk_dispatch x
                   WHERE x.task_id=t.id AND x.state IN ('sending','accepted','unknown'))) AS unresolved_order
         FROM ranked k
         JOIN desk_tasks t ON t.rowid=k.seq
         LEFT JOIN desk_direct d ON d.id=t.direct_id AND d.workspace=t.workspace
         WHERE (t.state<>'failed' OR k.attempt=1
                OR EXISTS(SELECT 1 FROM desk_dispatch x WHERE x.task_id=t.id))
           AND NOT EXISTS(SELECT 1 FROM desk_removed_tasks h
                 WHERE h.task_id=t.id AND h.generation=t.generation AND t.state IN ('stopped','failed'))
         ORDER BY k.active DESC, k.touched DESC, k.seq DESC LIMIT 200",
    )
    .bind(&a.workspace)
    .fetch_all(&db.app)
    .await?)
}

pub async fn list(db: &Store, a: &Access) -> Result<Vec<Task>> {
    Ok(listing(db, a)
        .await?
        .into_iter()
        .map(|entry| entry.task)
        .collect())
}

impl Task {
    pub(crate) async fn current(&self, db: &Store) -> Result<bool> {
        if db.root.join("TRADING_DISABLED").try_exists()? {
            return Ok(false);
        }
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_tasks WHERE id=? AND workspace=? AND generation=? AND state IN ('starting','running'))")
            .bind(&self.id).bind(&self.workspace).bind(self.generation).fetch_one(&db.app).await?)
    }
    pub(crate) async fn status(
        &self,
        db: &Store,
        state: &str,
        error: Option<String>,
    ) -> Result<bool> {
        self.progress(db, state, error, None).await
    }
    // Feed readiness never arms an account. A restarted local simulation
    // can already be running. Remote generations can only start once.
    pub(super) async fn preparing(&self, db: &Store, phase: &str) -> Result<bool> {
        let _guard = db.execution_guard().await?;
        if db.root.join("TRADING_DISABLED").try_exists()? {
            return Ok(false);
        }
        let changed = sqlx::query(
            "UPDATE desk_tasks SET feed_state=?,touched=unixepoch()
             WHERE id=? AND workspace=? AND generation=? AND account_id=? AND source_id=? AND
               (state='starting' OR (remote=0 AND state='running'))",
        )
        .bind(phase)
        .bind(&self.id)
        .bind(&self.workspace)
        .bind(self.generation)
        .bind(&self.account_id)
        .bind(&self.job_id)
        .execute(&db.app)
        .await?;
        Ok(changed.rows_affected() == 1)
    }
    // Transition once, after the exact account settings have been read back.
    // No delayed feed callback may restart a stopped/replaced task.
    pub(super) async fn activate(&self, db: &Store, phase: Option<&str>) -> Result<bool> {
        let _guard = db.execution_guard().await?;
        if db.root.join("TRADING_DISABLED").try_exists()? {
            return Ok(false);
        }
        let changed = sqlx::query(
            "UPDATE desk_tasks SET touched=unixepoch(),state='running',error=NULL,feed_state=?
             WHERE id=? AND workspace=? AND generation=? AND account_id=? AND source_id=?
               AND ((remote=0 AND state IN ('starting','running')) OR
                    (remote=1 AND state='starting' AND feed_state='verified'))",
        )
        .bind(phase)
        .bind(&self.id)
        .bind(&self.workspace)
        .bind(self.generation)
        .bind(&self.account_id)
        .bind(&self.job_id)
        .execute(&db.app)
        .await?;
        Ok(changed.rows_affected() == 1)
    }
    pub(super) async fn feed(&self, db: &Store, phase: Option<&str>) -> Result<bool> {
        self.progress(db, "running", None, phase).await
    }
    async fn progress(
        &self,
        db: &Store,
        state: &str,
        error: Option<String>,
        phase: Option<&str>,
    ) -> Result<bool> {
        let _guard = db.execution_guard().await?;
        let state = if state == "failed"
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM desk_dispatch WHERE task_id=?)",
            )
            .bind(&self.id)
            .fetch_one(&db.app)
            .await?
        {
            "reconcile"
        } else {
            state
        };
        let changed = sqlx::query(
            "UPDATE desk_tasks SET touched=unixepoch(),state=?1,error=?2,feed_state=?3
            WHERE workspace=?4 AND id=?5 AND generation=?6
              AND (state='running' OR (state='starting' AND ?1<>'running'))",
        )
        .bind(state)
        .bind(error)
        .bind(phase)
        .bind(&self.workspace)
        .bind(&self.id)
        .bind(self.generation)
        .execute(&db.app)
        .await?;
        Ok(changed.rows_affected() == 1)
    }
    pub(super) async fn run(&self, db: &Store) -> Result<()> {
        let metadata: String = sqlx::query_scalar(if self.direct {
            "SELECT metadata FROM desk_direct WHERE workspace=? AND id=?"
        } else {
            "SELECT metadata FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0"
        })
        .bind(&self.workspace)
        .bind(&self.job_id)
        .fetch_one(&db.app)
        .await?;
        let run = report::decode(&metadata)?;
        let plan = if self.follow || self.remote {
            super::feeds::Plan::pinned(db, &run, self.remote).await?
        } else {
            super::feeds::Plan::default()
        };
        // Pin the selected task before entering task-local routing. Otherwise
        // each layer of the cancellation selector moves a complete runner.
        let execution = plan.scope(Box::pin(self.execute(db)));
        if self.remote {
            let _lease = super::connected::lock(db, self)?;
            if !self.current(db).await? {
                return Ok(());
            }
            // Do not cancel a network request in flight. A stop invalidates
            // the next launchable intent but lets a received fill be protected.
            return execution.await;
        }
        // Poll also while preparing a long history. Dropping the replay rolls
        // back its uncommitted batch; the next run verifies the durable prefix.
        let stopped = async {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                if !self.current(db).await? {
                    return Ok(());
                }
            }
        };
        tokio::select! {done=execution=>done,done=stopped=>done}
    }
    async fn report_job(&self, db: &Store, a: &Access) -> Result<(Research, Job)> {
        let path = db
            .report_path(a, &self.job_id)
            .await?
            .context("回测依据已失效")?;
        let metadata: String = sqlx::query_scalar(
            "SELECT metadata FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0",
        )
        .bind(&self.workspace)
        .bind(&self.job_id)
        .fetch_one(&db.app)
        .await?;
        let run: Research = report::decode(&metadata)?;
        let job: Job = tokio::task::spawn_blocking(move || {
            backtest::verify(&path)?;
            read_json(&path.join("job.json"))
        })
        .await??;
        db.check_basis(a, &job).await?;
        Ok((run, job))
    }

    async fn execute(&self, db: &Store) -> Result<()> {
        if (self.remote || self.follow) && !self.preparing(db, "warming").await? {
            return Ok(());
        }
        let a = Access {
            workspace: self.workspace.clone(),
            role: "editor".into(),
        };
        let account =
            super::accounts::Account::find(&mut *db.app.acquire().await?, &a, &self.account_id)
                .await?;
        ensure!(
            self.remote == (account.environment != "paper"),
            "账户交易环境已变更"
        );
        let (run, job) = if self.direct {
            match Box::pin(super::direct::start_job(db, &a, self, &account)).await? {
                (run, Some(job)) => (run, job),
                (run, None) if run.ordered() => {
                    return Box::pin(super::dispatch::ordered::execute(
                        db, self, &a, account, run, None,
                    ))
                    .await;
                }
                (run, None) => {
                    return Box::pin(super::layered::execute(db, self, &a, account, run)).await;
                }
            }
        } else {
            self.report_job(db, &a).await?
        };
        if !self.current(db).await? {
            return Ok(());
        }
        ensure!(
            job.instrument.exchange == account.exchange && job.instrument.symbol == self.symbol,
            "账户平台或合约与任务不符"
        );
        if self.follow && run.ordered() && run.requires_prints() {
            return Box::pin(super::dispatch::ordered::execute(
                db,
                self,
                &a,
                account,
                run,
                Some(job),
            ))
            .await;
        }
        let name = format!("desk-{}", self.id);
        if account.environment != "paper" {
            return Box::pin(super::connected::run(db, self, &a, account, job, run)).await;
        }
        let trader = Trader::open(db, &self.workspace, &name, &job, false, false).await?;
        if !self.current(db).await? {
            return Ok(());
        }
        if !self.follow {
            let outcome = trader.run(&job, None).await?;
            let summary = db
                .job(&a, &self.job_id)
                .await?
                .and_then(|r| r.summary)
                .context("缺少回测摘要")?;
            ensure!(
                outcome.cash == summary.cash
                    && outcome.fills == summary.fills
                    && outcome.long_lots == summary.long_lots
                    && outcome.short_lots == summary.short_lots,
                "模拟账本与回测摘要不一致"
            );
            self.status(db, "finished", None).await?;
            return Ok(());
        }
        Box::pin(self.follow_paper(db, &a, trader, run, job)).await
    }

    async fn follow_paper(
        &self,
        db: &Store,
        a: &Access,
        trader: Trader,
        run: Research,
        job: Job,
    ) -> Result<()> {
        let source = Source::open(db, a, &run.source)?;
        let mut stream = trader.into_stream(job, run.until).await?;
        if matches!(source, Source::Public) {
            stream.use_funding(super::funding::start(&stream.job().instrument))?;
        }
        let step = i64::from(stream.job().data.interval_secs);
        let mut clock = Clock::new(&stream.job().instrument, &run, &stream.job().strategy)?;
        let mut notice = clock.notice(stream.last());
        if !self.activate(db, notice).await? {
            return Ok(());
        }
        let mut recovery = Recovery::new(db, self, &run.exchange);
        let public = matches!(source, Source::Public);
        let mut checked = tokio::time::Instant::now();
        loop {
            let cursor = stream.last();
            let event = clock.next(cursor).await?;
            if let Some((cause, at)) = clock.take_interruption(cursor) {
                recovery.begin("模拟盘行情", cause, at).await;
            }
            if checked.elapsed() >= Duration::from_millis(500) || matches!(event, Event::Close) {
                if !self.current(db).await? {
                    return Ok(());
                }
                let current = clock.notice(cursor);
                if !recovery.active() && current != notice {
                    notice = current;
                    if !self.feed(db, notice).await? {
                        return Ok(());
                    }
                }
                checked = tokio::time::Instant::now();
            }
            match event {
                Event::Check => {
                    if let Some(until) = clock.cash_horizon(cursor) {
                        stream.flush_funding(until).await?;
                    }
                    continue;
                }
                Event::Price(bar, ms) => {
                    if recovery.active() && recovery::now().abs_diff(ms) < recovery::ENTRY_MS as u64
                    {
                        recovery.resume(None, ms).await?;
                    }
                    stream.risk_only(public && recovery.blocked(ms, recovery::ENTRY_MS));
                    stream.trade(bar, ms).await?;
                    continue;
                }
                Event::Close => {}
            }
            let now = (chrono::Utc::now().timestamp_millis() - CLOSE_LAG_MS) / 1000;
            let end = (now / step * step).min(cursor + 1800 * step);
            if cursor >= end {
                continue;
            }
            let job = stream.job();
            let ttl = step.min(30) * 1000;
            if public && recovery::now() >= (cursor + step) * 1000 + ttl {
                recovery
                    .begin("模拟盘收盘", "正在补齐历史收盘", (cursor + step) * 1000)
                    .await;
            }
            let (bars, rows, interest, signals) = recovery
                .read(
                    "模拟盘收盘及策略依赖",
                    (cursor + step) * 1000,
                    None,
                    || async {
                        let linked = super::cross::collect(
                            &source,
                            &job.instrument,
                            &job.strategy,
                            cursor,
                            end,
                        );
                        let primary = async {
                            match source {
                                Source::Sample => {
                                    Ok(tape::sample(&run.symbol, cursor, end, step as u32)
                                        .collect())
                                }
                                Source::Public if end == cursor + step => {
                                    quotes::closed(&job.instrument, step as u32, cursor)
                                        .await
                                        .map(|b| vec![b])
                                }
                                Source::Public => {
                                    quotes::bars(&job.instrument, step as u32, cursor, end).await
                                }
                                Source::File { .. } => anyhow::bail!("固定归档不能跟随"),
                            }
                        };
                        let (bars, rows, interest, signals) = tokio::try_join!(
                            primary,
                            linked,
                            super::interest::next(job, &job.instrument, cursor, end, None),
                            Box::pin(super::inputs::next(job, cursor, end, None))
                        )?;
                        quotes::continuous(&bars, step as u32, cursor, end)?;
                        Ok::<_, anyhow::Error>((bars, rows, interest, signals))
                    },
                )
                .await?;
            stream.append_interest(interest)?;
            stream.set_cross(rows);
            stream.set_signals(signals);
            stream.risk_only(public && recovery.blocked((cursor + step) * 1000, ttl));
            for chunk in bars.chunks(256) {
                if !self.current(db).await? {
                    return Ok(());
                }
                stream.append(chunk).await?;
            }
            recovery.replayed(bars.len());
            if recovery.active() && recovery::now() < (stream.last() + step) * 1000 {
                recovery.resume(None, stream.last() * 1000).await?;
                clock.discard_pending();
            }
            notice = clock.notice(stream.last());
            if !recovery.active() && !self.feed(db, notice).await? {
                return Ok(());
            }
        }
    }
}

// Check the future layout without polling a runner or opening a workspace.
// These used to move several 100 KiB copies through each task-local layer.
#[test]
fn worker_stack_does_not_inline_all_market_and_execution_paths() {
    fn task_size<'a, F: Future>(_: impl FnOnce(&'a Task, &'a Store) -> F) -> usize {
        std::mem::size_of::<F>()
    }
    fn calibration_size<F: Future>(_: impl FnOnce(Store) -> F) -> usize {
        std::mem::size_of::<F>()
    }
    let task = task_size(Task::execute);
    let dispatch = task_size(Task::run);
    let calibration = calibration_size(super::calibration::worker);
    eprintln!("worker futures: task={task} dispatch={dispatch} calibration={calibration}");
    assert!(task < 49152 && dispatch < 49152 && calibration < 49152);
}
