//! The first closed bar at activation is a boundary, never an order.
//! Warm-up uses the original venue, with no cross-exchange gap filling.
use crate::{
    config::{JOB_FORMAT, Job},
    domain::Instrument,
    market::{Dataset, archive},
    storage::Store,
    strategy::Plan,
    workbench::{
        accounts::Account,
        cross,
        paper::Task,
        replay::{Research, check_range},
        tape::Source,
    },
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use sqlx::types::Json;

pub(in crate::workbench) async fn activation_data(
    run: &mut Research,
    source: &Source,
    plan: &Plan,
    contract: &Instrument,
) -> Result<Dataset> {
    let step = run.sample_seconds;
    let anchor = (Utc::now().timestamp() - 4) / i64::from(step) * i64::from(step);
    run.from = anchor - 300;
    run.until = anchor;
    crate::workbench::interest::supported(
        matches!(source, Source::Public),
        &contract.exchange,
        &plan.library,
    )?;
    let (first, warmup_5m) = run.warmup(source, plan, contract).await?;
    let linked = cross::collect(
        source,
        contract,
        &plan.strategy,
        run.first(source, plan)?,
        anchor,
    )
    .await?;
    let bars = source.bars(contract, step, step, first, anchor).await?;
    check_range(&bars, step, first, anchor)?;
    ensure!(
        bars.last().is_some_and(|b| b.ts == anchor),
        "预热缺少最新闭合行情"
    );
    Ok(Dataset {
        open_interest: crate::workbench::interest::collect(
            source,
            contract,
            &plan.library,
            run.first(source, plan)?,
            anchor,
            None,
        )
        .await?,
        ordered: None,
        version: format!("{} / {step}s / {anchor}", contract.exchange),
        interval_secs: step,
        cross: linked,
        bars,
        trade_from: Some(anchor),
        warmup_5m,
        replacements: vec![],
        references: Default::default(),
        archive: None,
        events: vec![],
    })
}

pub(in crate::workbench) async fn start_job(
    db: &Store,
    a: &Access,
    task: &Task,
    account: &Account,
) -> Result<(Research, Option<Job>)> {
    let (Json(mut run),cached):(Json<Research>,Option<Json<Job>>)=sqlx::query_as(
        "SELECT metadata,initial_job FROM desk_direct WHERE workspace=? AND id=? AND account_id=? AND revision=?")
        .bind(&a.workspace).bind(&task.job_id).bind(&account.id).bind(account.revision)
        .fetch_optional(&db.app).await?.context("启动配置或账户已变更")?;
    ensure!(
        task.follow && run.exchange == account.exchange && run.symbol == task.symbol,
        "任务与启动快照不一致"
    );
    ensure!(
        matches!(run.source.as_str(), "sample" | "public")
            && (!task.remote || run.source == "public"),
        "启动行情来源不正确"
    );
    if super::super::calibration::selected(&run.profile) || run.ordered() {
        ensure!(cached.is_none(), "实时信号不能使用固定回测快照");
        let (plan, _) = run.execution()?;
        super::supported(&plan.strategy)?;
        if task.remote
            && let Some(reason) = run.exchange_block(&plan.strategy)
        {
            anyhow::bail!("{reason}")
        }
        return Ok((run, None));
    }
    if let Some(Json(job)) = cached {
        ensure!(!task.remote, "交易所任务不得使用历史预热快照");
        run.until = job.data.trade_from.context("本地账本缺少启动时刻")?;
        return Ok((run, Some(job)));
    }
    let source = Source::open(db, a, &run.source)?;
    let (plan, simulation) = run.compile()?;
    super::supported(&plan.strategy)?;
    if task.remote
        && let Some(reason) = crate::workbench::connected::strategy_block(&plan.strategy)
    {
        anyhow::bail!("{reason}");
    }
    let instrument = source.instrument(&run.exchange, &run.symbol).await?;
    let data = activation_data(&mut run, &source, &plan, &instrument).await?;
    let mut job = Job {
        format: JOB_FORMAT.into(),
        strategy: plan.strategy,
        simulation,
        instrument,
        data,
        basis: None,
    };
    if !task.remote {
        // Store just the private pre-activation input. A paused paper ledger
        // must verify its original prefix, even if the saved strategy changes.
        let root = db.workspace(&a.workspace).join("inputs");
        let store = db.clone();
        job = tokio::task::spawn_blocking(move || -> Result<Job> {
            let _guard = store.write_guard()?;
            let bars = std::mem::take(&mut job.data.bars);
            let input = archive::create(
                &root,
                &job.instrument,
                job.data.interval_secs,
                bars.into_iter().map(Ok),
            )?;
            job.data.archive = Some(input.id);
            job.compile()?;
            Ok(job)
        })
        .await??;
        let _guard = db.execution_guard().await?;
        let saved=sqlx::query("UPDATE desk_direct SET initial_job=? WHERE id=? AND workspace=? AND initial_job IS NULL
            AND EXISTS(SELECT 1 FROM desk_tasks WHERE id=? AND generation=? AND direct_id=desk_direct.id AND state IN ('starting','running'))")
            .bind(Json(&job)).bind(&task.job_id).bind(&a.workspace).bind(&task.id).bind(task.generation)
            .execute(&db.app).await?;
        ensure!(saved.rows_affected() == 1, "任务已停止或启动快照已变更");
    }
    Ok((run, Some(job)))
}
