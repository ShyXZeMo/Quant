//! The owner reviews one set of frozen launches. A review cannot dispatch an
//! order. Only a matching, confirmed batch can bind it to the new task IDs.
use super::{
    accounts::{Account, uid},
    assignments::{self, Start},
    connected,
    paper::Task,
    supervisor,
};
use crate::{domain::fingerprint, storage::Store, workspace::Access};
use anyhow::{Result, ensure};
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
pub(crate) struct Review(String);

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
            .map(|t| (&t.account_id, t.revision, &t.job_id, t.follow))
            .collect();
        Ok(Self(fingerprint(&(id, session, &a.workspace, items))?))
    }

    pub(crate) async fn issue(
        db: &Store,
        a: &Access,
        session: &str,
        targets: &[Start],
    ) -> Result<String> {
        let id = uid();
        let review = Self::from_request(session, &id, a, targets)?;
        ensure!(
            !db.root.join("TRADING_DISABLED").try_exists()?,
            "恢复的备份已禁用执行"
        );
        let _guard = db.write_guard()?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        let runner = supervisor::availability(&mut tx).await?;
        ensure!(runner.owner_confirmation, "当前执行端不接受实盘确认");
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
                account.environment == "live"
                    && target.revision == Some(account.revision)
                    && account.exchange == run.exchange
                    && target.confirmation.is_none(),
                "账户、环境或策略版本有变化，请重新核对"
            );
            connected::validate(&account, target, &run)?;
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
        .execute(c)
        .await?;
        ensure!(
            used.rows_affected() == 1,
            "本次实盘确认已过期、已使用或参数有变化，请重新核对"
        );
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
