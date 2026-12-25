//! Review and consume one owner-authorized set of contract changes.
//! Read-only network checks run outside database transactions.
use super::{
    Access, Account, Adjustment, Result, Review, Start, Store, Task, allowed, assignments,
    connected, ensure,
};
use crate::exchange::private::PositionMode;
use anyhow::Context;
use std::collections::HashSet;

impl Review {
    pub(crate) async fn inspect(
        db: &Store,
        a: &Access,
        session: &str,
        targets: &[Start],
    ) -> Result<(String, Vec<Adjustment>)> {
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
                connected::validate(&account, target, &run)?;
                let (plan, sim) = run.compile()?;
                let mut api = connected::client(db, a, &account)?;
                api.use_margin(&run.profile)?;
                rows.push((
                    account,
                    api,
                    run.symbol,
                    plan.strategy.hedge,
                    plan.strategy.leverage,
                    sim.capital,
                ));
            }
        }
        let changes = futures_util::future::try_join_all(rows.into_iter().map(
            |(account, api, symbol, hedge, leverage, capital)| async move {
                let plan = async {
                    let (id, fresh) = api.snapshot().await?;
                    connected::save_snapshot(db, a, &account, &id, &fresh).await?;
                    ensure!(
                        fresh.positions.is_empty() && fresh.available >= capital,
                        "余额不足或账户已有持仓，未更改设置"
                    );
                    let from = PositionMode::from_snapshot(&fresh.mode)?;
                    let to = PositionMode::required(hedge);
                    ensure!(
                        account
                            .snapshot
                            .as_ref()
                            .is_some_and(|s| s.0["mode"] == fresh.mode),
                        "持仓模式已变化，请刷新核验后再试"
                    );
                    api.verify_flat_orders().await?;
                    if from != to {
                        api.verify_switch_scope(from).await?;
                    }
                    api.adjustment(&account.id, &symbol, from, to, leverage)
                        .await
                }
                .await;
                plan.map_err(|e| anyhow::anyhow!("{} · {e}", account.label))
            },
        ))
        .await?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let id = Self::record(db, a, session, targets, Some(&changes)).await?;
        Ok((id, changes))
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
        ensure!(
            used.rows_affected() == 1,
            "交易所设置与策略不一致，或核对已失效。请回到网页确认本次修改，未更改合约"
        );
        Ok(Self(expected.clone()))
    }
}
