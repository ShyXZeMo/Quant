//! The owner reviews one set of frozen launches. A review cannot dispatch an
//! order. Only a matching, confirmed batch can bind it to the new task IDs.
mod contract;
use super::{
    accounts::{Account, uid},
    assignments::{self, PositionChange, Start},
    connected,
    paper::Task,
    supervisor,
};
use crate::exchange::private::Adjustment;
use crate::{
    domain::fingerprint, exchange::private::PositionMode, storage::Store, workspace::Access,
};
use anyhow::{Result, ensure};
pub(crate) use contract::ContractPermit;
use sqlx::SqliteConnection;

pub(crate) fn allowed() -> bool {
    match std::env::var("QUANTXZEMO_ENABLE_LIVE") {
        Err(std::env::VarError::NotPresent) => true,
        Ok(value) => value == "1",
        _ => false,
    }
}

// A session-bound identifier, never the cookie or an exchange credential.
// Including the whole batch prevents partial submissions and mix-and-match.
pub(crate) struct Review(String, Vec<Adjustment>);

impl Review {
    pub(crate) fn from_request(
        session: &str,
        id: &str,
        a: &Access,
        targets: &[Start],
    ) -> Result<Self> {
        ensure!(
            a.can_write() && !session.is_empty(),
            "仅账户所有者可确认实盘"
        );
        ensure!(
            id.len() == 32 && (1..=16).contains(&targets.len()),
            "实盘确认无效"
        );
        let items: Vec<_> = targets
            .iter()
            .map(|t| {
                (
                    &t.account_id,
                    t.revision,
                    &t.job_id,
                    t.follow,
                    t.position_change,
                )
            })
            .collect();
        Ok(Self(
            fingerprint(&(id, session, &a.workspace, items))?,
            Vec::new(),
        ))
    }

    pub(crate) fn with_settings(mut self, settings: Vec<Adjustment>) -> Result<Self> {
        if !settings.is_empty() {
            self.0 = fingerprint(&(&self.0, &settings))?;
            self.1 = settings;
        }
        Ok(self)
    }

    pub(crate) async fn issue(
        db: &Store,
        a: &Access,
        session: &str,
        targets: &[Start],
    ) -> Result<String> {
        Self::record(db, a, session, targets, None).await
    }

    async fn record(
        db: &Store,
        a: &Access,
        session: &str,
        targets: &[Start],
        settings: Option<&[Adjustment]>,
    ) -> Result<String> {
        let id = uid();
        let review = Self::from_request(session, &id, a, targets)?
            .with_settings(settings.unwrap_or_default().to_vec())?;
        ensure!(
            !db.root.join("TRADING_DISABLED").try_exists()?,
            "恢复的备份已禁用执行"
        );
        let _guard = db.write_guard()?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        let runner = supervisor::availability(&mut tx).await?;
        ensure!(runner.online, "独立执行端离线，无法确认");
        let switching = targets.iter().any(|t| t.position_change.is_some());
        let mut environment = None;
        sqlx::query(
            "DELETE FROM desk_live_reviews WHERE task_id IS NULL AND created < unixepoch()-180",
        )
        .execute(&mut *tx)
        .await?;
        let mut unique = std::collections::HashSet::new();
        for target in targets {
            let account_id = target.account_id.as_deref().unwrap_or_default();
            ensure!(unique.insert(account_id), "不能重复选择同一账户");
            let account = Account::find(&mut tx, a, account_id).await?;
            let run = assignments::source(&mut tx, a, target).await?;
            ensure!(
                (account.environment == "live"
                    || ((switching || settings.is_some()) && account.environment == "demo"))
                    && environment.get_or_insert_with(|| account.environment.clone())
                        == &account.environment
                    && target.revision == Some(account.revision)
                    && account.exchange == run.exchange
                    && target.confirmation.is_none(),
                "账户、环境或策略版本有变化，请重新核对"
            );
            ensure!(
                account.environment != "live" || runner.owner_confirmation,
                "当前执行端不接受实盘确认"
            );
            let (_, peers) = super::isolation::Peers::plan(
                &mut tx,
                &account,
                &run,
                target.position_change.is_some(),
            )
            .await?;
            connected::validate(&account, target, &run, &peers)?;
            sqlx::query("INSERT INTO desk_live_reviews(review,workspace,account_id,revision,source_id) VALUES(?,?,?,?,?)")
                .bind(&review.0).bind(&a.workspace).bind(account_id)
                .bind(account.revision).bind(&target.job_id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(id)
    }

    pub(super) async fn bind(
        &self,
        c: &mut SqliteConnection,
        task: &Task,
        revision: i64,
        change: Option<PositionChange>,
    ) -> Result<()> {
        let used = sqlx::query(
            "UPDATE desk_live_reviews SET task_id=?, generation=?
            WHERE review=? AND workspace=? AND account_id=? AND revision=? AND source_id=?
            AND task_id IS NULL AND unixepoch()-created BETWEEN 0 AND 180",
        )
        .bind(&task.id)
        .bind(task.generation)
        .bind(&self.0)
        .bind(&task.workspace)
        .bind(&task.account_id)
        .bind(revision)
        .bind(&task.job_id)
        .execute(&mut *c)
        .await?;
        ensure!(
            used.rows_affected() == 1,
            "本次启动确认已过期、已使用或参数有变化，请重新核对"
        );
        if let Some(proposal) = self.1.iter().find(|p| p.account_id == task.account_id) {
            ensure!(proposal.symbol == task.symbol, "已核对的合约和任务不符");
            sqlx::query("INSERT INTO desk_contract_switches(task_id,proposal) VALUES(?,?)")
                .bind(&task.id)
                .bind(sqlx::types::Json(proposal))
                .execute(&mut *c)
                .await?;
        }
        if let Some(change) = change {
            sqlx::query("INSERT INTO desk_mode_switches(task_id,from_mode,to_mode) VALUES(?,?,?)")
                .bind(&task.id)
                .bind(change.from.name())
                .bind(change.to.name())
                .execute(c)
                .await?;
        }
        Ok(())
    }
}

// Only a task that holds a persisted owner approval may arm its own client.
// Restarted, stopped and replaced generations have no matching grant.
pub(crate) struct Permit(());

impl Permit {
    pub(super) async fn for_task(db: &Store, task: &Task, account: &Account) -> Result<Self> {
        ensure!(
            allowed()
                && account.environment == "live"
                && task.account_id == account.id
                && task.remote
                && task.current(db).await?,
            "实盘已锁定或任务不再有效"
        );
        let ok: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_live_reviews
            WHERE task_id=? AND generation=? AND workspace=? AND account_id=? AND revision=? AND source_id=?)")
            .bind(&task.id).bind(task.generation).bind(&task.workspace).bind(&account.id)
            .bind(account.revision).bind(&task.job_id).fetch_one(&db.app).await?;
        ensure!(ok, "任务缺少账户所有者的实盘确认");
        Ok(Self(()))
    }
}

/// Consumed by value by the adapter. A trade grant alone can never change mode.
/// The durable claim precedes the single POST, including ambiguous failures.
pub(crate) struct ModePermit(PositionMode);

impl ModePermit {
    pub(crate) fn target(&self) -> PositionMode {
        self.0
    }

    pub(super) async fn claim(
        db: &Store,
        task: &Task,
        account: &Account,
        from: PositionMode,
        to: PositionMode,
    ) -> Result<Self> {
        ensure!(
            from != to
                && task.account_id == account.id
                && task.remote
                && task.current(db).await?
                && (account.environment == "demo" || (account.environment == "live" && allowed())),
            "账户或任务已变化，取消切换持仓模式"
        );
        let _guard = db.write_guard()?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        let used = sqlx::query(
            "UPDATE desk_mode_switches SET consumed=unixepoch()
             WHERE task_id=?1 AND from_mode=?2 AND to_mode=?3 AND consumed IS NULL
             AND unixepoch()-created BETWEEN 0 AND 180 AND EXISTS(
               SELECT 1 FROM desk_live_reviews r JOIN desk_tasks t ON t.id=r.task_id
               WHERE r.task_id=?1 AND r.workspace=?4 AND t.workspace=r.workspace
                 AND r.account_id=?5 AND t.account_id=r.account_id AND r.revision=?6
                 AND r.source_id=?7 AND t.source_id=r.source_id
                 AND r.generation=?8 AND t.generation=r.generation
                 AND t.remote=1 AND t.state='starting'
                 AND NOT EXISTS(SELECT 1 FROM desk_tasks p WHERE p.account_id=t.account_id AND p.remote=1
                     AND p.id<>t.id AND p.state IN ('starting','running','reconcile')))",
        )
        .bind(&task.id)
        .bind(from.name())
        .bind(to.name())
        .bind(&task.workspace)
        .bind(&account.id)
        .bind(account.revision)
        .bind(&task.job_id)
        .bind(task.generation)
        .execute(&mut *tx)
        .await?;
        ensure!(
            used.rows_affected() == 1,
            "账户与策略持仓模式不一致，切换未获确认或已过期，请重新核对"
        );
        // A failed/ambiguous write must not leave an old ready snapshot.
        let cleared = sqlx::query(
            "UPDATE desk_accounts SET snapshot=NULL WHERE id=? AND workspace=? AND revision=?
             AND verified_id=? AND retired=0 AND environment=? AND exchange=?
             AND json_extract(snapshot,'$.mode')=?",
        )
        .bind(&account.id)
        .bind(&task.workspace)
        .bind(account.revision)
        .bind(&account.verified_id)
        .bind(&account.environment)
        .bind(&account.exchange)
        .bind(from.name())
        .execute(&mut *tx)
        .await?;
        ensure!(
            cleared.rows_affected() == 1,
            "账户核验状态已变化，取消切换持仓模式"
        );
        tx.commit().await?;
        Ok(Self(to))
    }
}
