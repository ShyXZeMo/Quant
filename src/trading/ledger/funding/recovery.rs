//! A stopped, failed or reconciliation-only desk cannot advance its clock.
//! Reopen only the existing invoice, under the two ordinary writer leases.
//! No strategy, broker, order or account credentials are loaded here.
use super::super::{Store, View};
use super::{
    Account, Identity, Instrument, Journal, Portfolio, Request, Snapshot, Update, Value, json,
};
use anyhow::{Context, Result, ensure};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions, types::Json};
use std::fs::OpenOptions;

const INACTIVE: &str = "SELECT a.exchange,a.environment,a.account,a.workspace,a.symbol
 FROM desk_tasks AS t JOIN execution_accounts AS a
 ON a.workspace=t.workspace AND a.account='desk-'||t.id AND a.symbol=t.symbol
 AND a.environment=CASE WHEN t.remote THEN 'recorded' ELSE 'paper' END
 WHERE t.state IN ('stopped','failed','finished','reconcile')";

impl Store {
    pub(crate) async fn funding_sources(&self, id: Option<&str>) -> Result<Vec<Identity>> {
        Ok(
            sqlx::query_as(&format!("{INACTIVE} AND (?1 IS NULL OR t.id=?1)"))
                .bind(id)
                .fetch_all(&self.app)
                .await?,
        )
    }

    pub(crate) async fn unsettled(
        &self,
        key: &Identity,
    ) -> Result<Vec<(Instrument, Request, Option<super::Binding>)>> {
        let opts = SqliteConnectOptions::new()
            .filename(key.location(self)?.join("ledger.sqlite3"))
            .read_only(true);
        let mut conn = SqliteConnection::connect_with(&opts).await?;
        let mut tx = conn.begin().await?;
        let has:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='funding_events')").fetch_one(&mut *tx).await?;
        if !has {
            return Ok(vec![]);
        }
        let rows: Vec<(i64, Json<Snapshot>)> = sqlx::query_as(
            "SELECT cutoff,snapshot FROM funding_events WHERE posting IS NULL ORDER BY cutoff",
        )
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let view:Option<Json<View>>=sqlx::query_scalar(
            "SELECT view FROM machine WHERE singleton=1 AND coalesce(json_extract(state,'$.audit_only'),0)=0"
        ).fetch_optional(&mut *tx).await?;
        let Some(Json(view)) = view else {
            return Ok(vec![]);
        };
        ensure!(view.key == *key, "待结算资金费账本归属不符");
        tx.commit().await?;
        conn.close().await?;
        rows.into_iter()
            .map(|(at, Json(row))| {
                row.check(key, at)?;
                let req = row.request();
                Ok((row.instrument, req, row.binding))
            })
            .collect()
    }

    /// Network IO has already completed before any guard is acquired. A
    /// concurrent restart either owns the running journal or reads our commit.
    pub(crate) async fn record_funding(
        &self,
        key: &Identity,
        inst: &Instrument,
        update: Update,
    ) -> Result<Option<Request>> {
        let mut update = update;
        if matches!(update.outcome, super::Outcome::Paid(_)) && key.environment == "recorded" {
            if self.root.join("TRADING_DISABLED").try_exists()? {
                return Ok(None);
            }
            // Reserve only a still-open, verified liability. Commit ownership
            // first, then recheck the binding and inactive task under both locks.
            let Some((instrument, _, Some(binding))) = self
                .unsettled(key)
                .await?
                .into_iter()
                .find(|(_, req, _)| req.at == update.at)
            else {
                return Ok(None);
            };
            ensure!(instrument == *inst, "资金费市场合约规格不一致");
            update.outcome = self
                .own_payment(key, &binding, update.at, update.outcome)
                .await?;
        }
        let _guard = self.write_guard()?;
        if self.root.join("TRADING_DISABLED").try_exists()? {
            return Ok(None);
        }
        let mut gate = self.app.begin_with("BEGIN IMMEDIATE").await?;
        let registered: Option<Identity> = sqlx::query_as(&format!(
            "{INACTIVE} AND a.exchange=? AND a.environment=? AND a.account=? AND a.workspace=?"
        ))
        .bind(&key.exchange)
        .bind(&key.environment)
        .bind(&key.account)
        .bind(&key.workspace)
        .fetch_optional(&mut *gate)
        .await?;
        if registered.as_ref() != Some(key) {
            return Ok(None);
        }
        let dir = key.location(self)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(".trader.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock).context("此结算账本已有活动执行端")?;
        let opts = SqliteConnectOptions::new()
            .filename(dir.join("ledger.sqlite3"))
            .create_if_missing(false)
            .busy_timeout(std::time::Duration::from_millis(50));
        let mut conn = SqliteConnection::connect_with(&opts).await?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let row: Option<Json<Snapshot>> = sqlx::query_scalar(
            "SELECT snapshot FROM funding_events WHERE cutoff=? AND posting IS NULL",
        )
        .bind(update.at)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(Json(s)) = row else { return Ok(None) };
        s.check(key, update.at)?;
        ensure!(s.instrument == *inst, "资金费市场合约规格不一致");
        if let Some(link) = &s.binding {
            let current:bool=sqlx::query_scalar("SELECT EXISTS(
                SELECT 1 FROM desk_accounts a JOIN desk_tasks t ON a.id=t.account_id AND t.workspace=a.workspace
                WHERE a.workspace=? AND a.id=? AND a.exchange=? AND a.environment=? AND a.revision=? AND a.verified_id=?
                AND a.retired=0 AND a.credential_ref IS NOT NULL AND 'desk-'||t.id=? AND t.symbol=? AND t.remote=1
            )").bind(&key.workspace).bind(&link.account).bind(&key.exchange).bind(&link.environment)
                .bind(link.revision).bind(&link.verified).bind(&key.account).bind(&key.symbol)
                .fetch_one(&mut *gate).await?;
            if !current {
                update.outcome = super::Outcome::Pending(super::Waiting::Identity);
            }
        }
        if let super::Outcome::Pending(why) = update.outcome
            && s.waiting == Some(why)
        {
            return Ok(Some(s.request()));
        }
        let row:Option<(Json<View>,Json<Value>)>=sqlx::query_as(
            "SELECT view,state FROM machine WHERE singleton=1 AND coalesce(json_extract(state,'$.audit_only'),0)=0"
        ).fetch_optional(&mut *tx).await?;
        let Some((Json(mut view), Json(mut state))) = row else {
            return Ok(None);
        };
        ensure!(view.key == *key, "待结算资金费账本归属不符");
        let mut journal = Journal::default();
        journal.pending.insert(update.at, s);
        journal.deferred.push(update);
        let layered = state.get("layered").is_some();
        if !update.outcome.monetary() {
            journal.drain(update.seen, |_, _, _, _| unreachable!("no posting"), false)?;
        } else if layered {
            let mut portfolio: Portfolio = serde_json::from_value(state["layered"].take())?;
            let before = portfolio.stats().funding;
            journal.layered(&mut portfolio, None, update.seen)?;
            let stats = portfolio.stats();
            view.cash -= stats.funding - before;
            state["account"]["stats"] = json!(stats);
            for f in portfolio.legs() {
                if let Some(a) = &f.active
                    && a.open() > 0
                {
                    let pos = &mut state["account"]["legs"][a.reference.side().index()]["position"];
                    ensure!(pos.is_object(), "资金费持仓方向与账户不一致");
                    pos["funding"] = json!(f.balance.funds);
                }
            }
            state["layered"] = json!(portfolio);
        } else {
            let mut account: Account = serde_json::from_value(state["account"].take())?;
            ensure!(account.cash == view.cash, "资金费入账前账户余额不一致");
            journal.account(&mut account, inst.units(), update.seen)?;
            view.cash = account.cash;
            state["account"] = json!(account);
        }
        let pending = journal.pending.get(&update.at).map(Snapshot::request);
        if update.outcome.monetary() {
            ensure!(view.cash.is_finite(), "资金费入账金额越界");
            let changed = sqlx::query("UPDATE machine SET view=?,state=? WHERE singleton=1")
                .bind(Json(&view))
                .bind(Json(&state))
                .execute(&mut *tx)
                .await?;
            ensure!(changed.rows_affected() == 1, "资金费入账时交易账本已变化");
        }
        journal.write(&mut tx).await?;
        tx.commit().await?;
        conn.close().await?;
        drop(lock);
        gate.commit().await?;
        super::notify(key);
        Ok(pending)
    }
}
