//! Freeze and verify an account's own capital, leverage and contract before
//! starting the task. These overrides never mutate the shared strategy.
mod inputs;
use super::{
    accounts::{self, Account, uid},
    direct::{self, Direct},
    paper::Task,
    replay::Research,
    report,
    tape::Source,
};
use crate::{exchange::private::PositionMode, storage::Store, workspace::Access};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    pub job_id: Option<String>,
    pub direct: Option<Direct>,
    pub targets: Vec<Allocation>,
    #[serde(default)]
    pub review_position_changes: bool,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub account_id: String,
    pub revision: i64,
    pub initial_usdt: Option<f64>,
    pub leverage: Option<u16>,
    pub max_notional_usdt: Option<f64>,
    pub fixed_notional_usdt: Option<f64>,
}
impl Allocation {
    pub(crate) fn apply(
        &self,
        variant: &mut Research,
        strategy: &crate::strategy::Strategy,
        sim: &crate::config::Simulation,
    ) {
        let s = &mut variant.research_settings;
        if let Some(n) = self.initial_usdt.filter(|v| *v != sim.capital) {
            s.initial_usdt = Some(n);
        }
        if let Some(n) = self.leverage.filter(|v| *v != strategy.leverage) {
            s.leverage = Some(n);
        }
        if let Some(n) = self.max_notional_usdt.filter(|v| {
            Some(*v) != strategy.risk.max_notional_usdt
                || variant.profile["projection"]["allocation"]["principal"]["notional"] == "scaled"
        }) {
            s.max_notional_usdt = Some(n);
        }
        if let Some(n) = self.fixed_notional_usdt {
            s.fixed_notional_usdt = Some(n);
        }
    }
}
#[derive(Serialize)]
pub struct Prepared {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_sources: Option<String>,
    pub account_id: String,
    pub revision: i64,
    pub exchange: String,
    pub job_id: String,
    pub status: String,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionChange {
    pub(crate) from: PositionMode,
    pub(crate) to: PositionMode,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub position_change: Option<PositionChange>,
    pub job_id: String,
    pub account_id: Option<String>,
    pub revision: Option<i64>,
    #[serde(default)]
    pub follow: bool,
    pub confirmation: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub targets: Vec<Start>,
    pub review_id: Option<String>,
    #[serde(default)]
    pub confirm_position_changes: bool,
    #[serde(default)]
    pub inspect_settings: bool,
    #[serde(default)]
    pub(crate) confirm_settings: Vec<crate::exchange::private::Adjustment>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub task_id: Option<String>,
    pub job_id: Option<String>,
    pub generation: Option<i64>,
    #[serde(default)]
    pub follow: bool,
}

async fn research(c: &mut SqliteConnection, a: &Access, id: &str) -> Result<Research> {
    let raw:String=sqlx::query_scalar("SELECT d.metadata FROM desk_runs d JOIN jobs j ON j.id=d.job_id AND j.workspace=d.workspace
        WHERE d.workspace=? AND d.job_id=? AND d.hidden=0 AND j.status='completed'
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)")
        .bind(&a.workspace).bind(id).fetch_optional(c).await?.context("请选择本工作区已完成的回测作为开仓依据")?;
    let run = report::decode(&raw)?;
    ensure!(
        !run.frozen_events(),
        "此报告绑定了历史事件，请在回测页回放，或选用已保存的策略直接启动"
    );
    Ok(run)
}

#[derive(Default)]
struct Selection {
    ids: HashSet<String>,
    environment: Option<String>,
}
impl Selection {
    fn add(&mut self, account: &Account, revision: Option<i64>) -> Result<()> {
        ensure!(self.ids.insert(account.id.clone()), "不能重复选择同一账户");
        ensure!(
            self.environment
                .get_or_insert_with(|| account.environment.clone())
                == &account.environment,
            "同一批次不能混合不同交易环境"
        );
        ensure!(
            revision == Some(account.revision),
            "账户设置已更新，请重新核对参数"
        );
        Ok(())
    }
}

pub async fn prepare(db: &Store, a: &Access, input: Prepare) -> Result<Vec<Prepared>> {
    ensure!(
        a.can_write() && (1..=16).contains(&input.targets.len()),
        "每批可选择 1 至 16 个账户"
    );
    let mut selected = Selection::default();
    let (original, report) = match (input.job_id, input.direct) {
        (None, Some(d)) => (d.resolve(db, a).await?, None),
        (Some(id), None) => (
            research(&mut *db.app.acquire().await?, a, &id).await?,
            Some(id),
        ),
        _ => anyhow::bail!("请选择一项策略或回测依据"),
    };
    ensure!(
        !original.binance_daily(),
        "币安日档报告仅用于历史回测，不能作为启动账户的行情依据"
    );
    let mut c = db.app.acquire().await?;
    let mut variants = vec![];
    let source = Source::open(db, a, &original.source)?;
    let (plan, sim) = original.execution()?;
    if report.is_none() {
        direct::supported(&plan.strategy)?;
    }
    let (_, feeds) = super::feeds::Config::read(&mut c).await?;
    for target in input.targets {
        let account = Account::find(&mut c, a, &target.account_id).await?;
        selected.add(&account, Some(target.revision))?;
        let mut variant = original.clone();
        variant.bind_exchange(source.venue(Some(&account.exchange))?)?;
        if report.is_none() || variant.market_sources.is_some() {
            let routes = super::feeds::Plan::for_config(
                db,
                &variant,
                account.environment != "paper",
                &feeds,
            )?;
            if report.is_none() {
                variant.market_sources = routes.binding();
            } else {
                routes.verify(&variant)?;
            }
        }
        ensure!(
            account.environment == "paper" || variant.source == "public",
            "交易所 API 账户只能使用公开行情"
        );
        ensure!(
            variant.exchange == original.exchange || variant.research_settings.basis_id.is_none(),
            "切换平台时请先在目标平台重建凯利样本"
        );
        if account.environment != "paper"
            && let Some(reason) = original.exchange_block(&plan.strategy)
        {
            anyhow::bail!("{reason}");
        }
        if account.environment != "paper" {
            let mode = account
                .snapshot
                .as_ref()
                .and_then(|s| s.0["mode"].as_str())
                .context("请先核验交易所账户")?;
            let required = PositionMode::required(plan.strategy.hedge);
            if input.review_position_changes && required.name() != mode {
                PositionMode::from_snapshot(mode)?;
                super::connected::check_flat(&account)?;
            } else {
                required.check(mode)?;
            }
        }
        if report.is_some() && account.environment != "paper" && target.initial_usdt.is_none() {
            variant.research_settings.initial_usdt = None;
        }
        target.apply(&mut variant, &plan.strategy, &sim);
        let (compiled, simulation) = variant.execution()?;
        if account.environment != "paper" {
            super::connected::check_budget(&account, simulation.capital)?;
            let (_, peers) =
                super::isolation::Peers::plan(&mut c, &account, &variant, false).await?;
            peers.cached(&account, simulation.capital)?;
        }
        variants.push((account, variant, compiled.strategy, simulation));
    }
    drop(c);
    // Validate the effective per-account override before freezing any member
    // of the batch. No database connection is held during public requests.
    futures_util::future::try_join_all(
        variants
            .iter()
            .filter(|(account, ..)| account.environment == "live")
            .map(|(account, run, strategy, _)| {
                super::contracts::limits::check(&account.exchange, &run.symbol, strategy.leverage)
            }),
    )
    .await?;
    // Neither path can start a task. The separate launch transaction must
    // still validate the individual accounts and confirmations.
    let Some(job_id) = report else {
        return direct::freeze(db, a, variants).await;
    };
    let mut out = vec![];
    let mut inputs = inputs::BatchInputs::open(db, a, original, job_id).await?;
    for (account, variant, strategy, sim) in variants {
        let market_sources = variant.market_sources.as_ref().map(|plan| plan.label());
        let id = inputs.resolve(variant, strategy, sim).await?;
        let row = db.job(a, &id).await?.context("账户回测已不可用")?;
        out.push(Prepared {
            market_sources,
            job_id: id,
            account_id: account.id,
            revision: account.revision,
            exchange: account.exchange,
            status: row.status,
        });
    }
    Ok(out)
}

pub(super) async fn source(
    c: &mut SqliteConnection,
    a: &Access,
    target: &Start,
) -> Result<Research> {
    if target.job_id.starts_with("direct-") {
        direct::lookup(c, a, target).await
    } else {
        research(c, a, &target.job_id).await
    }
}

pub async fn launch(db: &Store, a: &Access, targets: Vec<Start>) -> Result<Vec<Task>> {
    launch_reviewed(db, a, targets, None).await
}

pub(crate) async fn launch_reviewed(
    db: &Store,
    a: &Access,
    targets: Vec<Start>,
    review: Option<super::consent::Review>,
) -> Result<Vec<Task>> {
    ensure!(a.can_write(), "工作区只读");
    ensure!(
        !db.root.join("TRADING_DISABLED").try_exists()?,
        "恢复的备份已禁用执行"
    );
    ensure!(
        (1..=16).contains(&targets.len()),
        "每批可启动 1 至 16 个账户"
    );
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let switching = targets.iter().any(|t| t.position_change.is_some());
    ensure!(
        !switching || review.is_some(),
        "切换持仓模式需要账户所有者核对并确认"
    );
    let mut selection = Selection::default();
    let mut base = None;
    let mut out = vec![];
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM desk_tasks WHERE workspace=? AND state IN ('starting','running')",
    )
    .bind(&a.workspace)
    .fetch_one(&mut *tx)
    .await?;
    ensure!(
        count + targets.len() as i64 <= 32,
        "同时运行的任务已达到上限"
    );
    let mut feeds = None;
    for target in targets {
        let direct = target.job_id.starts_with("direct-");
        let r = source(&mut tx, a, &target).await?;
        let anchor = crate::domain::fingerprint(&(
            &r.profile,
            &r.source,
            &r.signal_version,
            r.signal_mode(),
            &r.data_sources,
            &r.symbol,
            r.from,
            r.until,
            r.sample_seconds,
            r.runtime,
            r.evaluation_ms,
        ))?;
        ensure!(
            base.get_or_insert_with(|| anchor.clone()) == &anchor,
            "同一批次须使用相同的策略、合约、行情源和区间"
        );
        let account = match &target.account_id {
            Some(id) => Account::find(&mut tx, a, id).await?,
            None => accounts::default_paper(&mut tx, a, &r.exchange).await?,
        };
        let rev = if target.account_id.is_none() {
            Some(account.revision)
        } else {
            target.revision
        };
        selection.add(&account, rev)?;
        ensure!(
            !switching || account.environment != "paper",
            "本地模拟账户无需切换持仓模式"
        );
        ensure!(
            account.exchange == r.exchange,
            "账户交易所与策略依据不一致，请重新核对账户"
        );
        ensure!(
            !target.follow || matches!(r.source.as_str(), "public" | "sample"),
            "本地归档仅支持固定回放"
        );
        // Recheck the reviewed public sources inside the same transaction
        // that consumes approval. A stale selection must not create a task.
        if r.market_sources.is_some() && (target.follow || account.environment != "paper") {
            let config = match &mut feeds {
                Some(cfg) => cfg,
                None => feeds.insert(super::feeds::Config::read(&mut tx).await?.1),
            };
            super::feeds::Plan::for_config(db, &r, account.environment != "paper", config)?
                .verify(&r)?;
        }
        if target.follow {
            let (plan, _) = r.execution()?;
            ensure!(
                plan.strategy.events.is_none(),
                "历史事件因子没有持续更新来源，只能在覆盖区间固定回放"
            );
        }
        let mut isolation = None;
        if account.environment != "paper" {
            let (slot, peers) = super::isolation::Peers::plan(
                &mut tx,
                &account,
                &r,
                target.position_change.is_some(),
            )
            .await?;
            isolation = slot.map(sqlx::types::Json);
            // A one-use review binds the session, workspace, account revision and
            // exact jobs. A text field adds no authority to a reviewed live start.
            if account.environment == "live" && review.is_some() && target.confirmation.is_none() {
                super::connected::validate(&account, &target, &r, &peers)?;
            } else {
                super::connected::authorize(&account, &target, &r, &peers)?;
            }
            let runner = super::supervisor::availability(&mut tx).await?;
            ensure!(runner.online, "独立执行端离线，未启动交易所任务");
            ensure!(
                account.environment != "live" || runner.owner_confirmation,
                "当前执行端不接受实盘确认"
            );
        }
        let occupied:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_tasks WHERE account_id=? AND symbol=? AND state IN ('starting','running','reconcile'))")
            .bind(&account.id).bind(&r.symbol).fetch_one(&mut *tx).await?;
        ensure!(
            !occupied,
            "{} 的 {} 已有运行中或待对账任务",
            account.label,
            r.symbol
        );
        let column = if direct { "direct_id" } else { "job_id" };
        let query = format!("INSERT INTO desk_tasks(id,{column},workspace,account_id,symbol,state,follow,remote,isolation) VALUES(?,?,?,?,?,'starting',?,?,?)
          ON CONFLICT(account_id,{column}) WHERE remote=0 DO UPDATE SET state='starting',generation=generation+1,follow=excluded.follow,touched=unixepoch(),error=NULL,feed_state=NULL,recovery=NULL
          WHERE workspace=excluded.workspace AND state IN ('stopped','finished','failed') AND (follow=excluded.follow OR excluded.follow=1)
          RETURNING *");
        let task: Task = sqlx::query_as(&query)
            .bind(uid())
            .bind(&target.job_id)
            .bind(&a.workspace)
            .bind(&account.id)
            .bind(&r.symbol)
            .bind(target.follow)
            .bind(account.environment != "paper")
            .bind(isolation)
            .fetch_optional(&mut *tx)
            .await?
            .context("当前任务已有跟随进度，不能退回固定回放")?;
        if account.environment == "live"
            || switching
            || review.is_some() && account.environment == "demo"
        {
            review
                .as_ref()
                .context("请由账户所有者核对并确认本次实盘任务")?
                .bind(&mut tx, &task, account.revision, target.position_change)
                .await?;
        } else {
            ensure!(review.is_none(), "实盘确认不能用于模拟账户");
        }
        out.push(task);
    }
    tx.commit().await?;
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    pub task_id: String,
    pub generation: i64,
}

pub async fn remove(db: &Store, a: &Access, q: Remove) -> Result<()> {
    ensure!(a.can_write(), "工作区只读");
    let _guard = db.write_guard()?;
    let changed = sqlx::query(
        "INSERT INTO desk_removed_tasks(task_id,generation)
         SELECT id,generation FROM desk_tasks t WHERE workspace=? AND id=? AND generation=?
           AND (state='stopped' OR (state='failed' AND NOT EXISTS(
               SELECT 1 FROM desk_dispatch x WHERE x.task_id=t.id)))
         ON CONFLICT(task_id) DO UPDATE SET generation=excluded.generation,removed=unixepoch()",
    )
    .bind(&a.workspace)
    .bind(q.task_id)
    .bind(q.generation)
    .execute(&db.app)
    .await?;
    ensure!(
        changed.rows_affected() == 1,
        "任务已变化，仅可移除已暂停或无需对账的异常任务"
    );
    Ok(())
}

pub async fn stop(db: &Store, a: &Access, q: Stop) -> Result<Task> {
    ensure!(a.can_write(), "工作区只读");
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let records: Vec<Task> = sqlx::query_as(
        "SELECT * FROM desk_tasks WHERE workspace=? AND state IN ('starting','running')
        AND (? IS NULL OR id=?) AND (? IS NULL OR source_id=?) LIMIT 2",
    )
    .bind(&a.workspace)
    .bind(&q.task_id)
    .bind(&q.task_id)
    .bind(&q.job_id)
    .bind(&q.job_id)
    .fetch_all(&mut *tx)
    .await?;
    ensure!(q.task_id.is_some() || q.job_id.is_some(), "缺少任务标识");
    ensure!(records.len() == 1, "请选择唯一的运行账户和任务");
    let task = &records[0];
    ensure!(
        q.generation.is_none_or(|n| task.generation == n),
        "任务已被重新启动，请刷新后核对"
    );
    let account = Account::find(&mut tx, a, &task.account_id).await?;
    let state = if account.environment == "paper" {
        "stopped"
    } else {
        "reconcile"
    };
    let result = sqlx::query_as(
        "UPDATE desk_tasks SET state=?,generation=generation+1,touched=unixepoch(),feed_state=NULL
        WHERE workspace=? AND id=? AND generation=? RETURNING *",
    )
    .bind(state)
    .bind(&a.workspace)
    .bind(&task.id)
    .bind(task.generation)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result)
}
