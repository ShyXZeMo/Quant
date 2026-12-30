//! Review and consume one owner-authorized set of contract changes.
//! Read-only network checks run outside database transactions.
use super::{
    Access, Account, Adjustment, Result, Review, Start, Store, Task, allowed, assignments,
    connected, ensure,
};
use crate::exchange::private::PositionMode;
use anyhow::Context;
use std::collections::{BTreeMap, HashSet};

#[derive(serde::Serialize)]
pub(crate) struct Inspection {
    pub(crate) review_id: String,
    pub(crate) settings_changes: Vec<Adjustment>,
    checked_modes: BTreeMap<String, PositionMode>,
}

impl Review {
    pub(crate) async fn inspect(
        db: &Store,
        a: &Access,
        session: &str,
        targets: &[Start],
    ) -> Result<Inspection> {
        ensure!(
            a.can_write() && !session.is_empty() && (1..=16).contains(&targets.len()),
            "请由账户所有者核对本批参数"
        );
        ensure!(
            !db.root.join("TRADING_DISABLED").try_exists()?,
            "恢复的备份不能访问交易所账户"
        );
        let mut seen = HashSet::new();
        let mut rows = vec![];
        let mut environment = None;
        {
            let mut c = db.app.acquire().await?;
            let runner = super::supervisor::availability(&mut c).await?;
            ensure!(runner.online, "独立执行端离线，无法核对");
            for target in targets {
                let id = target.account_id.as_deref().context("缺少交易账户")?;
                ensure!(seen.insert(id), "不能重复选择同一账户");
                let account = Account::find(&mut c, a, id).await?;
                let run = assignments::source(&mut c, a, target).await?;
                ensure!(
                    (account.environment == "demo"
                        || account.environment == "live" && runner.owner_confirmation)
                        && environment.get_or_insert_with(|| account.environment.clone())
                            == &account.environment
                        && account.exchange == run.exchange
                        && target.revision == Some(account.revision)
                        && target.confirmation.is_none(),
                    "账户或策略已变化，或当前执行端不接受该环境"
                );
                let (_, peers) = crate::workbench::isolation::Peers::plan(
                    &mut c,
                    &account,
                    &run,
                    target.position_change.is_some(),
                )
                .await?;
                connected::validate(&account, target, &run, &peers)?;
                let (plan, sim) = run.execution()?;
                let mut api = connected::client(db, a, &account)?;
                api.use_margin(&run.profile)?;
                rows.push((
                    account,
                    api,
                    run.symbol,
                    plan.strategy.hedge,
                    plan.strategy.leverage,
                    sim.capital,
                    peers,
                ));
            }
        }
        let changes = futures_util::future::try_join_all(rows.into_iter().map(
            |(account, api, symbol, hedge, leverage, capital, peers)| async move {
                let plan = async {
                    let (id, mut fresh) = api.snapshot().await?;
                    connected::save_snapshot(db, a, &account, &id, &fresh).await?;
                    peers.available(&fresh, capital)?;
                    let from = PositionMode::from_snapshot(&fresh.mode)?;
                    let to = PositionMode::required(hedge);
                    ensure!(
                        from == to || !peers.any(),
                        "其他逐仓任务仍在运行，不能切换账户持仓模式"
                    );
                    peers.project(&mut fresh)?;
                    ensure!(
                        fresh.positions.is_empty(),
                        "余额不足或账户已有持仓，未更改设置"
                    );
                    api.verify_flat_orders(&peers.symbols).await?;
                    if from != to {
                        api.verify_switch_scope(from).await?;
                    }
                    let adjustment = api
                        .adjustment(&account.id, &symbol, from, to, leverage)
                        .await?;
                    Ok::<_, anyhow::Error>((account.id.clone(), from, to, adjustment))
                }
                .await;
                plan.map_err(|e| anyhow::anyhow!("{} · {e}", account.label))
            },
        ))
        .await?;
        // The exchange can change between login and review. Bind the nonce to
        // the newly observed transition, never the cached proposal. Changes
        // after this point still invalidate the one-use task authorization.
        let mut inspected = targets.to_vec();
        let mut checked_modes = BTreeMap::new();
        let mut settings_changes = Vec::new();
        for (target, (id, from, to, change)) in inspected.iter_mut().zip(changes) {
            ensure!(target.account_id.as_ref() == Some(&id), "账户核对顺序错误");
            target.position_change =
                (from != to).then_some(assignments::PositionChange { from, to });
            checked_modes.insert(id, from);
            settings_changes.extend(change);
        }
        let review_id = Self::record(db, a, session, &inspected, Some(&settings_changes)).await?;
        Ok(Inspection {
            review_id,
            settings_changes,
            checked_modes,
        })
    }
}

pub(crate) struct ContractPermit(Adjustment);

impl ContractPermit {
    pub(crate) fn take(self) -> Adjustment {
        self.0
    }

    /// The reviewed values must still match before any change, including
    /// a change of position mode that could reset the contract defaults.
    pub(in crate::workbench) async fn claim(
        db: &Store,
        task: &Task,
        account: &Account,
        expected: &Adjustment,
    ) -> Result<Self> {
        ensure!(
            task.remote
                && task.account_id == account.id
                && expected.account_id == account.id
                && task.symbol == expected.symbol
                && (account.environment == "demo" || account.environment == "live" && allowed())
                && !db.root.join("TRADING_DISABLED").try_exists()?
                && task.current(db).await?,
            "任务或授权已失效，取消设置"
        );
        let _guard = db.write_guard()?;
        let used=sqlx::query("UPDATE desk_contract_switches SET consumed=unixepoch()
            WHERE task_id=?1 AND proposal=?2 AND consumed IS NULL AND unixepoch()-created BETWEEN 0 AND 180
            AND EXISTS (SELECT 1 FROM desk_live_reviews r JOIN desk_tasks t ON t.id=r.task_id
              JOIN desk_accounts a ON a.id=r.account_id AND a.workspace=r.workspace
              WHERE r.task_id=?1 AND r.workspace=?3 AND t.workspace=r.workspace AND r.generation=?4
              AND t.generation=r.generation AND r.source_id=?5 AND t.source_id=r.source_id
              AND r.account_id=?6 AND t.account_id=r.account_id AND r.revision=?7 AND a.revision=r.revision
              AND a.retired=0 AND a.verified_id=?8 AND json_extract(a.snapshot,'$.mode')=?9
              AND t.remote=1 AND t.state='starting')")
            .bind(&task.id).bind(sqlx::types::Json(expected)).bind(&task.workspace).bind(task.generation)
            .bind(&task.job_id).bind(&account.id).bind(account.revision).bind(&account.verified_id).bind(expected.from.name())
            .execute(&db.app).await?;
        if used.rows_affected() != 1 {
            // Diagnostics only. Never relax the atomic comparison or retry.
            let reason: Option<String> = sqlx::query_scalar(
                "SELECT CASE
                    WHEN c.consumed IS NOT NULL THEN '本次设置核对已使用'
                    WHEN unixepoch()-c.created NOT BETWEEN 0 AND 180 THEN '本次设置核对已超时（有效期 180 秒）'
                    WHEN c.proposal<>?1 THEN '交易所设置已变化，与确认内容不一致'
                    ELSE '任务或账户版本已变化' END
                 FROM desk_contract_switches c JOIN desk_tasks t ON c.task_id=t.id
                 WHERE t.id=?2 AND t.workspace=?3 AND t.generation=?4 AND t.account_id=?5"
            ).bind(sqlx::types::Json(expected)).bind(&task.id).bind(&task.workspace)
             .bind(task.generation).bind(&account.id).fetch_optional(&db.app).await?;
            anyhow::bail!(
                "{}，未更改合约。请在网页重新核对本次修改",
                reason.as_deref().unwrap_or("缺少本次合约设置的确认记录")
            );
        }
        Ok(Self(expected.clone()))
    }
}
