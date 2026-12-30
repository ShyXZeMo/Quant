//! Exchange-backed accounts are armed separately from local replays.
//! Restoring a backup or restarting the process never re-arms an API account.
use super::{
    accounts::{Account, Target},
    assignments::Start,
    isolation::Peers,
    paper::Task,
    replay::Research,
};
use crate::{
    config::Job,
    exchange::private::{Client, PositionMode, Snapshot},
    storage::Store,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;

pub fn live_enabled() -> bool {
    std::env::var("QUANTXZEMO_ENABLE_LIVE").is_ok_and(|v| v == "1")
}

pub(super) fn client(db: &Store, a: &Access, account: &Account) -> Result<Client> {
    Client::new(
        account.exchange.parse()?,
        &account.environment,
        account.unlock(db, a)?,
    )
}

pub async fn verify(db: &Store, a: &Access, target: &Target) -> Result<Account> {
    ensure!(a.can_write(), "只读工作区不可核验账户");
    ensure!(
        !db.root.join("TRADING_DISABLED").try_exists()?,
        "恢复的备份不能访问交易所账户"
    );
    // Retain the identity constraint, but revoke the previous readiness check
    // before any network I/O. A failed refresh cannot authorize a later start.
    let account: Account = {
        let _guard = db.write_guard()?;
        sqlx::query_as(
            "UPDATE desk_accounts SET snapshot=NULL
             WHERE workspace=? AND id=? AND revision=? AND retired=0
             AND environment IN ('demo','live') RETURNING *",
        )
        .bind(&a.workspace)
        .bind(&target.id)
        .bind(target.revision)
        .fetch_optional(&db.app)
        .await?
        .context("未找到可核验的交易账户或账户已变化，请刷新")?
    };
    let api = client(db, a, &account)?;
    let (id, data) = api.snapshot().await?;
    save_snapshot(db, a, &account, &id, &data).await
}

pub(crate) async fn save_snapshot(
    db: &Store,
    a: &Access,
    account: &Account,
    id: &str,
    data: &Snapshot,
) -> Result<Account> {
    let _guard = db.write_guard()?;
    let result=sqlx::query_as("UPDATE desk_accounts SET verified_id=?,snapshot=? WHERE id=? AND workspace=? AND revision=? AND retired=0
         AND (verified_id IS NULL OR verified_id=?) RETURNING *")
        .bind(id).bind(sqlx::types::Json(data)).bind(&account.id).bind(&a.workspace).bind(account.revision).bind(id)
        .fetch_optional(&db.app).await;
    if matches!(&result,Err(sqlx::Error::Database(e)) if e.is_unique_violation()) {
        anyhow::bail!("该平台和环境已绑定同一交易账户")
    }
    result?.context("交易账户身份或版本已变化，停止同步")
}

/// The report and both launch phases must describe the same saved rules.
pub(crate) fn strategy_block(s: &crate::strategy::Strategy) -> Option<&'static str> {
    if s.calibrated.is_some() {
        Some("历史校准指令仅限回测，不能启动交易账户。")
    } else if s.risk.stop_long.is_none() || s.risk.stop_short.is_none() {
        Some("交易所执行要求多、空两个方向都设置保护止损。")
    } else if s.events.is_some() || !s.references.is_empty() {
        Some("此策略依赖未接入交易所跟随的事件或额外行情，只能本地回放。")
    } else {
        None
    }
}

pub(crate) fn confirmation(live: bool, account_id: &str, job_id: &str) -> String {
    let phrase = if live {
        "确认实盘下单"
    } else {
        "确认模拟盘下单"
    };
    format!("{phrase}:{account_id}:{job_id}")
}

pub(super) fn authorize(
    account: &Account,
    target: &Start,
    run: &Research,
    peers: &Peers,
) -> Result<()> {
    let live = account.environment == "live";
    validate(account, target, run, peers)?;
    ensure!(
        target.confirmation.as_deref()
            == Some(confirmation(live, &account.id, &target.job_id).as_str()),
        "请逐户核对平台、环境、资金和策略参数后确认"
    );
    Ok(())
}

pub(super) fn check_budget(account: &Account, capital: f64) -> Result<()> {
    let snapshot = &account.snapshot.as_ref().context("请先核验交易所账户")?.0;
    let available = snapshot["available"]
        .as_f64()
        .context("账户可用余额未更新，请刷新核验")?;
    ensure!(
        capital <= available,
        "{} 的本次资金预算超出可用 USDT 余额，请调整该账户预算或刷新核验",
        account.label
    );
    Ok(())
}

pub(super) fn validate(
    account: &Account,
    target: &Start,
    run: &Research,
    peers: &Peers,
) -> Result<()> {
    ensure!(
        target.follow && run.source == "public",
        "交易所账户只允许跟随新发布的公开行情"
    );
    let snapshot = &account.snapshot.as_ref().context("请先核验交易所账户")?.0;
    ensure!(
        account.verified_id.is_some()
            && snapshot["checked_at"]
                .as_i64()
                .is_some_and(|t| (0..=180).contains(&(Utc::now().timestamp() - t))),
        "账户核验已过期，请刷新"
    );
    let (plan, sim) = run.execution()?;
    check_budget(account, sim.capital)?;
    let required = PositionMode::required(plan.strategy.hedge);
    let actual = snapshot["mode"].as_str().unwrap_or_default();
    if let Some(change) = target.position_change {
        ensure!(
            change.to == required && change.from != change.to && change.from.name() == actual,
            "账户持仓模式或策略已变化，请重新核对"
        );
    } else {
        required.check(actual)?;
    }
    if let Some(reason) = run.exchange_block(&plan.strategy) {
        anyhow::bail!("{reason}");
    }
    if target.position_change.is_some() {
        check_flat(account)?;
    }
    peers.cached(account, sim.capital)
}

pub(super) fn check_flat(account: &Account) -> Result<()> {
    let snapshot = &account.snapshot.as_ref().context("请先核验交易所账户")?.0;
    ensure!(
        snapshot["positions"]
            .as_array()
            .is_some_and(|p| p.is_empty()),
        "请先核对账户现有仓位，启动时要求空仓"
    );
    Ok(())
}

pub(super) async fn run(
    db: &Store,
    task: &Task,
    a: &Access,
    account: Account,
    job: Job,
    run: Research,
) -> Result<()> {
    let broker = runner(db, task, a, account, &run, job.strategy.leverage).await?;
    Box::pin(broker.execute(job, run)).await
}

pub(super) async fn runner<'a>(
    db: &'a Store,
    task: &'a Task,
    a: &'a Access,
    account: Account,
    run: &Research,
    leverage: u16,
) -> Result<super::dispatch::Runner<'a>> {
    let mut api = client(db, a, &account)?;
    api.use_margin(&run.profile)?;
    if let Some(slot) = task.isolation.as_deref() {
        let (job, sim) = run.execution()?;
        ensure!(
            task.symbol == run.symbol
                && task.account_id == account.id
                && task.workspace == a.workspace
                && Some(*slot) == super::isolation::Slot::of(run, job.strategy.hedge, sim.capital)?,
            "逐仓额度或模式与任务快照不一致"
        );
    }
    if account.environment == "live" {
        let permit = super::consent::Permit::for_task(db, task, &account).await?;
        // Re-check frozen launches made before the current contract limits.
        super::contracts::limits::check(&account.exchange, &run.symbol, leverage).await?;
        api.authorize(permit);
    }
    Ok(super::dispatch::Runner {
        db,
        task,
        access: a,
        account,
        api: std::sync::Arc::new(api),
    })
}

/// Keep the account lock compatible with older runners. Isolated tasks
/// hold a shared account lease plus an exclusive contract lease through
/// their final exchange receipt. A legacy/crossed lease stays exclusive.
pub(super) fn lock(db: &Store, task: &Task) -> Result<(std::fs::File, Option<std::fs::File>)> {
    let id = &task.account_id;
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "账户标识无效");
    let take = |name: String, shared: bool| -> Result<std::fs::File> {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(db.root.join(name))?;
        if shared {
            fs2::FileExt::try_lock_shared(&f)
        } else {
            fs2::FileExt::try_lock_exclusive(&f)
        }
        .map_err(|_| anyhow::anyhow!("账户或该合约仍在处理回执，请稍后核对"))?;
        Ok(f)
    };
    let shared = task.remote && task.isolation.is_some();
    let account = take(format!(".account-{id}.lock"), shared)?;
    let contract = if shared {
        let key = crate::domain::fingerprint(&task.symbol)?;
        Some(take(format!(".account-{id}-{key}.lock"), false)?)
    } else {
        None
    };
    Ok((account, contract))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub task_id: String,
    pub generation: i64,
    pub confirmation: String,
}

pub async fn reconcile(db: &Store, a: &Access, q: Review) -> Result<Task> {
    ensure!(
        a.can_write() && q.confirmation == format!("已核对交易所:{}", q.task_id),
        "请确认已经在交易所核对全部成交、仓位和挂单"
    );
    let task:Task=sqlx::query_as("SELECT * FROM desk_tasks WHERE workspace=? AND id=? AND generation=? AND remote=1 AND state='reconcile'")
      .bind(&a.workspace).bind(&q.task_id).bind(q.generation).fetch_optional(&db.app).await?.context("没有对应的待对账任务")?;
    let _lock = lock(db, &task)?;
    let account = Account::find(&mut *db.app.acquire().await?, a, &task.account_id).await?;
    let api = client(db, a, &account)?;
    let (id, snapshot) = api.snapshot().await?;
    let peers = Peers::for_task(db, &account, &task).await?;
    ensure!(
        Some(&id) == account.verified_id.as_ref(),
        "交易所账户未核对通过"
    );
    peers.flat(&serde_json::to_value(&snapshot)?)?;
    api.verify_flat_orders(&peers.symbols).await?;
    save_snapshot(db, a, &account, &id, &snapshot).await?;
    let _guard = db.write_guard()?;
    record_review(db, a, &q, account.revision, &id, snapshot.checked_at).await
}

// Invoked only under the account lock after checking identity, flat exposure
// and open orders. A partial write must never leave an unreviewed stopped task.
async fn record_review(
    db: &Store,
    a: &Access,
    q: &Review,
    revision: i64,
    identity: &str,
    checked: i64,
) -> Result<Task> {
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    // Recheck the *full* account snapshot under the same transaction. A
    // concurrently retired peer must never excuse an unknown open position.
    let task:Task=sqlx::query_as("SELECT * FROM desk_tasks WHERE workspace=? AND id=? AND generation=? AND state='reconcile' AND remote=1")
        .bind(&a.workspace).bind(&q.task_id).bind(q.generation).fetch_one(&mut *tx).await?;
    let account = Account::find(&mut tx, a, &task.account_id).await?;
    let peers = Peers::in_transaction(&mut tx, &account, &task).await?;
    peers.flat(&account.snapshot.as_ref().context("请先刷新交易账户")?.0)?;
    let stopped: Task = sqlx::query_as("UPDATE desk_tasks SET state='stopped',feed_state=NULL,generation=generation+1,touched=unixepoch(),error='已人工核对，原始回执保留'
        WHERE workspace=? AND id=? AND generation=? AND state='reconcile' AND remote=1
          AND EXISTS(SELECT 1 FROM desk_accounts a WHERE a.workspace=desk_tasks.workspace
            AND a.id=desk_tasks.account_id AND a.revision=? AND a.retired=0 AND a.verified_id=?
            AND json_type(a.snapshot,'$.positions')='array'
            AND json_extract(a.snapshot,'$.checked_at')=?)
        RETURNING *")
        .bind(&a.workspace).bind(&q.task_id).bind(q.generation).bind(revision).bind(identity).bind(checked)
        .fetch_optional(&mut *tx).await?.context("任务或账户核验状态已变化，请重新核对")?;
    sqlx::query(
        "INSERT INTO desk_reviewed_receipts
        SELECT x.task_id,x.sequence,x.client_id,x.created,x.response,
               t.generation,t.touched,t.workspace,t.account_id,t.source_id
        FROM desk_dispatch x JOIN desk_tasks t ON t.id=x.task_id
        WHERE x.task_id=? AND x.state='accepted' AND x.created<=? AND x.created<=t.touched
          AND json_type(x.response,'$.exchange_order')='text'
          AND length(trim(json_extract(x.response,'$.exchange_order')))>0",
    )
    .bind(&q.task_id)
    .bind(checked)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::upgrade::ensure_idle;
    use crate::workbench::{catalog::Catalog, profile};
    use serde_json::json;

    async fn pending_fixture() -> Result<(tempfile::TempDir, Store, Access, Review)> {
        let root = tempfile::tempdir()?;
        let db = Store::open(root.path()).await?;
        sqlx::raw_sql(
            "INSERT INTO workspaces(id) VALUES('owner');
             INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,snapshot)
             VALUES('a','owner','gate','live','fixture','verified',json_object('positions',json('[]'),'checked_at',200));
             INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
             VALUES('d','owner','a',1,'{}',json_object('profile_id','D2-1'));
             INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote)
             VALUES('t','d','owner','a','ETH_USDT','reconcile',1,1);
             INSERT INTO desk_live_reviews(review,workspace,account_id,revision,source_id,task_id,generation,created)
             VALUES('review','owner','a',1,'d','t',1,90);
             INSERT INTO desk_dispatch(task_id,sequence,client_id,state,request,response,created)
             VALUES('t',0,'client','accepted','{}',json_object('exchange_order','receipt'),100);")
             .execute(&db.app).await?;
        Ok((
            root,
            db,
            Access {
                workspace: "owner".into(),
                role: "editor".into(),
            },
            Review {
                task_id: "t".into(),
                generation: 1,
                confirmation: "已核对交易所:t".into(),
            },
        ))
    }

    #[tokio::test]
    async fn isolated_review_and_locks_never_release_the_sibling() -> Result<()> {
        let (_root, db, a, q) = pending_fixture().await?;
        sqlx::raw_sql("UPDATE desk_tasks SET isolation=json_object('mode','dual','budget',400);
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote,isolation)
            VALUES('btc','d','owner','a','BTC_USDT','running',1,1,json_object('mode','dual','budget',500));")
            .execute(&db.app).await?;
        let mut task: Task = sqlx::query_as("SELECT * FROM desk_tasks WHERE id='t'")
            .fetch_one(&db.app)
            .await?;
        task.account_id = uuid::Uuid::new_v4().simple().to_string();
        let eth = lock(&db, &task)?;
        assert!(lock(&db, &task).is_err());
        task.symbol = "BTC_USDT".into();
        let btc = lock(&db, &task)?;
        task.isolation = None;
        assert!(lock(&db, &task).is_err());
        drop(eth);
        assert!(lock(&db, &task).is_err());
        drop(btc);
        let exclusive = lock(&db, &task)?;
        assert!(lock(&db, &task).is_err());
        drop(exclusive);

        for (symbol, mode) in [
            ("ETH_USDT", "isolated"),
            ("SOL_USDT", "isolated"),
            ("BTC_USDT", "crossed"),
            ("BTC_USDT", "isolated"),
        ] {
            sqlx::query("UPDATE desk_accounts SET snapshot=json_set(snapshot,'$.positions',json_array(json_object('symbol',?,'margin',?))) WHERE id='a'")
                .bind(symbol).bind(mode).execute(&db.app).await?;
            let result = record_review(&db, &a, &q, 1, "verified", 200).await;
            if symbol == "BTC_USDT" && mode == "isolated" {
                assert_eq!(result?.state, "stopped");
            } else {
                assert!(result.is_err());
            }
        }
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT state FROM desk_tasks WHERE id='btc'")
                .fetch_one(&db.app)
                .await?,
            "running"
        );
        Ok(())
    }

    #[tokio::test]
    async fn isolated_schema_retains_legacy_exclusivity_and_rejects_mixed_modes() -> Result<()> {
        let (root, db, _, _) = pending_fixture().await?;
        sqlx::raw_sql("DROP TRIGGER desk_slot_insert; DROP TRIGGER desk_slot_update;
            ALTER TABLE desk_tasks DROP COLUMN isolation;
            CREATE UNIQUE INDEX desk_remote_owner ON desk_tasks(account_id) WHERE remote=1 AND state IN ('starting','running','reconcile');")
            .execute(&db.app).await?;
        db.app.close().await;
        let db = Store::open(root.path()).await?;
        let insert="INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote,isolation)
            VALUES('btc','d','owner','a',?,'running',1,1,json_object('mode',?,'budget',300))";
        let add = |symbol: &'static str, mode: &'static str| {
            sqlx::query(insert).bind(symbol).bind(mode).execute(&db.app)
        };
        assert!(add("BTC_USDT", "dual").await.is_err());
        sqlx::query(
            "UPDATE desk_tasks SET isolation=json_object('mode','dual','budget',400) WHERE id='t'",
        )
        .execute(&db.app)
        .await?;
        assert!(add("BTC_USDT", "single").await.is_err());
        assert!(add("ETH_USDT", "dual").await.is_err());
        add("BTC_USDT", "dual").await?;
        for value in [
            "NULL",
            "json_object('mode','single','budget',500)",
            "json_object('mode','dual','budget',0)",
        ] {
            let sql = format!("UPDATE desk_tasks SET isolation={value} WHERE id='t'");
            assert!(sqlx::query(&sql).execute(&db.app).await.is_err());
        }
        let db = Store::open(root.path()).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_tasks WHERE remote=1")
                .fetch_one(&db.app)
                .await?,
            2
        );
        Ok(())
    }

    #[tokio::test]
    async fn review_links_only_the_observed_receipt_in_the_same_transaction() -> Result<()> {
        let (_root, db, a, q) = pending_fixture().await?;
        let mut cx = db.app.acquire().await?;
        assert!(ensure_idle(&mut cx).await.is_err());
        assert!(
            record_review(&db, &a, &q, 2, "verified", 200)
                .await
                .is_err()
        );
        assert!(
            record_review(&db, &a, &q, 1, "different", 200)
                .await
                .is_err()
        );
        assert!(
            record_review(&db, &a, &q, 1, "verified", 199)
                .await
                .is_err()
        );
        sqlx::query("CREATE TRIGGER abort_review BEFORE INSERT ON desk_reviewed_receipts BEGIN SELECT RAISE(ABORT,'fixture'); END")
            .execute(&mut *cx).await?;
        assert!(
            record_review(&db, &a, &q, 1, "verified", 200)
                .await
                .is_err()
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT state FROM desk_tasks")
                .fetch_one(&mut *cx)
                .await?,
            "reconcile"
        );
        sqlx::query("DROP TRIGGER abort_review")
            .execute(&mut *cx)
            .await?;
        let stopped = record_review(&db, &a, &q, 1, "verified", 200).await?;
        assert_eq!(stopped.state, "stopped");
        assert_eq!(stopped.generation, 2);
        assert!(
            record_review(&db, &a, &q, 1, "verified", 200)
                .await
                .is_err()
        );
        ensure_idle(&mut cx).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT state FROM desk_dispatch")
                .fetch_one(&mut *cx)
                .await?,
            "accepted"
        );
        sqlx::query("UPDATE desk_accounts SET snapshot=NULL,revision=revision+1")
            .execute(&mut *cx)
            .await?;
        ensure_idle(&mut cx).await?;
        for sql in [
            "UPDATE desk_dispatch SET state='unknown'",
            "UPDATE desk_dispatch SET state='sending'",
            "UPDATE desk_dispatch SET response='{}'",
            "UPDATE desk_dispatch SET client_id='other'",
            "UPDATE desk_tasks SET generation=3",
            "UPDATE desk_tasks SET state='reconcile'",
            "DELETE FROM desk_reviewed_receipts",
            "INSERT INTO desk_dispatch(task_id,sequence,client_id,state,request) VALUES('t',1,'second','accepted','{}')",
        ] {
            let mut tx = db.app.begin().await?;
            sqlx::query(sql).execute(&mut *tx).await?;
            assert!(ensure_idle(&mut tx).await.is_err(), "{sql}");
            tx.rollback().await?;
        }
        let catalog = Catalog::load(&db, &a, None).await?;
        assert!(catalog.delete(&db, &a, 0, "D2-1").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn previous_manual_review_requires_all_evidence_and_survives_restart() -> Result<()> {
        let (root, db, _a, _q) = pending_fixture().await?;
        let mut cx = db.app.acquire().await?;
        sqlx::raw_sql(
            "DROP TABLE desk_reviewed_receipts;
            UPDATE desk_tasks SET state='stopped',generation=2,touched=210;",
        )
        .execute(&mut *cx)
        .await?;
        assert!(ensure_idle(&mut cx).await.is_err());
        sqlx::query("UPDATE desk_tasks SET error='已人工核对，原始回执保留'")
            .execute(&mut *cx)
            .await?;
        ensure_idle(&mut cx).await?;
        for sql in [
            "UPDATE desk_live_reviews SET revision=2",
            "UPDATE desk_live_reviews SET source_id='other'",
            "DELETE FROM desk_live_reviews",
            "UPDATE desk_tasks SET generation=1",
            "UPDATE desk_tasks SET remote=0",
            "UPDATE desk_tasks SET touched=99",
            "UPDATE desk_accounts SET snapshot=NULL",
            "UPDATE desk_accounts SET snapshot=json_set(snapshot,'$.positions',json('[{}]'))",
            "UPDATE desk_accounts SET snapshot=json_set(snapshot,'$.checked_at',99)",
            "UPDATE desk_dispatch SET response='{}'",
            "UPDATE desk_dispatch SET state='sending'",
            "UPDATE desk_dispatch SET state='unknown'",
        ] {
            let mut tx = db.app.begin().await?;
            sqlx::query(sql).execute(&mut *tx).await?;
            assert!(ensure_idle(&mut tx).await.is_err(), "{sql}");
            tx.rollback().await?;
        }
        drop(cx);
        db.app.close().await;
        let new = Store::open(root.path()).await?;
        ensure_idle(&mut *new.app.acquire().await?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_reviewed_receipts")
                .fetch_one(&new.app)
                .await?,
            1
        );
        sqlx::query("DELETE FROM desk_reviewed_receipts")
            .execute(&new.app)
            .await?;
        new.app.close().await;
        let again = Store::open(root.path()).await?;
        assert!(ensure_idle(&mut *again.app.acquire().await?).await.is_err());
        Ok(())
    }

    #[test]
    fn exchange_eligibility_uses_compiled_rules_not_name_or_direction() -> Result<()> {
        let library = Catalog::default();
        for row in library
            .factor_profiles
            .iter()
            .chain(&library.managed_profiles)
        {
            let symbol = row["rules"]["contract"].as_str().unwrap_or("ETH_USDT");
            let (plan, _) = profile::compile(row, symbol, &Default::default())?;
            let id = row["id"].as_str().unwrap();
            assert!(strategy_block(&plan.strategy).is_none(), "{id}");
            let mut s = plan.strategy;
            let mode = PositionMode::required(s.hedge);
            let dual = matches!(id, "A3-1" | "D2-1" | "HS-OI-BTC-N" | "HS-OI-ETH-N");
            assert_eq!(s.hedge, dual, "{id}");
            assert_eq!(mode.check("dual").is_ok(), dual, "{id}");
            assert_eq!(mode.check("single").is_ok(), !dual, "{id}");
            assert!(mode.check("view").is_err());
            s.risk.stop_long = None;
            assert!(strategy_block(&s).unwrap().contains("止损"));
        }
        Ok(())
    }

    #[test]
    fn linked_modules_offer_both_shared_and_legacy_split_hedging() -> Result<()> {
        let mut row = Catalog::default().find("ETH-A1").unwrap().clone();
        for (hedge, split) in [(true, None), (true, Some(36)), (false, None)] {
            let mut p = row.clone();
            if let Some(pct) = split {
                p["execution_modules"]["context"]["long_pct"] = json!(pct);
            } else {
                p["execution_modules"]["context"]["hedge"] = json!(hedge);
            }
            let (plan, _) = profile::compile(&p, "ETH_USDT", &Default::default())?;
            assert!(plan.strategy.stages.adaptive.is_some());
            assert_eq!(plan.strategy.hedge, hedge);
            assert_eq!(plan.strategy.risk.long_share_pct, split.map(f64::from));
            assert!(strategy_block(&plan.strategy).is_none());
        }
        row["execution_modules"]["context"]["hedge"] = json!(false);
        row["execution_modules"]["context"]["long_pct"] = json!(36);
        assert!(profile::compile(&row, "ETH_USDT", &Default::default()).is_err());
        Ok(())
    }

    #[test]
    fn frozen_dual_profiles_pass_account_authorization_only_with_matching_snapshots() -> Result<()>
    {
        let library = Catalog::default();
        let mut target = Start {
            position_change: None,
            job_id: "report".into(),
            account_id: Some("account".into()),
            revision: Some(1),
            follow: true,
            confirmation: Some("确认模拟盘下单:account:report".into()),
        };
        for id in ["A3-1", "D2-1"] {
            let run = Research {
                market_sources: None,
                data_sources: None,
                aggregate_exchanges: Default::default(),
                profile: library.find(id).unwrap().clone(),
                revision: Some(library.revision),
                exchange: "gate".into(),
                symbol: "ETH_USDT".into(),
                source: "public".into(),
                start: "2026-10-01".into(),
                end: "2026-10-02".into(),
                from: 1790812800,
                until: 1790899200,
                sample_seconds: 60,
                rolling_snapshot: false,
                signal_version: None,
                signal_source: Default::default(),
                playback: None,
                runtime: None,
                evaluation_ms: None,
                research_settings: Default::default(),
            };
            let before = crate::domain::fingerprint(&run)?;
            let mut account = Account {
                id: "account".into(),
                label: "test".into(),
                exchange: run.exchange.clone(),
                environment: "demo".into(),
                created: 0,
                revision: 1,
                credential_ref: None,
                verified_id: Some("verified".into()),
                snapshot: None,
            };
            for (mode, age, flat, allowed) in [
                ("dual", 0, true, true),
                ("dual", 181, true, false),
                ("dual", 0, false, false),
                ("view", 0, true, false),
                ("single", 0, true, false),
                ("single", 181, true, false),
                ("single", 0, false, false),
            ] {
                account.snapshot = Some(sqlx::types::Json(
                    serde_json::json!({"mode":mode,"checked_at":Utc::now().timestamp()-age,
                    "available":1e9,"positions":if flat{vec![]}else{vec![1,-1]}}),
                ));
                target.position_change = None;
                assert_eq!(
                    authorize(&account, &target, &run, &Peers::default()).is_ok(),
                    allowed,
                    "{id} {mode} {age} {flat}"
                );
                target.position_change = Some(crate::workbench::assignments::PositionChange {
                    from: PositionMode::Single,
                    to: PositionMode::Dual,
                });
                assert_eq!(
                    authorize(&account, &target, &run, &Peers::default()).is_ok(),
                    mode == "single" && age == 0 && flat,
                    "{id} {mode} {age} {flat}"
                );
            }
            assert_eq!(crate::domain::fingerprint(&run)?, before);
        }
        Ok(())
    }
}
