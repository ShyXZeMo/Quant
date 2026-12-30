//! Exchange tasks share an account only when the frozen strategies explicitly
//! use isolated contracts with the same account-wide position mode. The
//! account snapshot stays complete. Each execution sees only its own inventory
//! plus unexpected rows, which the existing strict validators must reject.
use super::{accounts::Account, paper::Task, replay::Research};
use crate::{
    exchange::{
        private::{MarginMode, PositionMode, Snapshot},
        venue::Venue,
    },
    storage::Store,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{SqliteConnection, types::Json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
};

// Each data directory has a single execution supervisor. Serialize just the
// final cash check and entry through its receipt, even when another contract
// is still starting. Never make an exit or native stop wait for this lock.
type Openings = HashMap<String, Weak<tokio::sync::Mutex<()>>>;
pub(super) fn opening(account: &str) -> Arc<tokio::sync::Mutex<()>> {
    static OPENINGS: LazyLock<Mutex<Openings>> = LazyLock::new(Default::default);
    let mut map = OPENINGS.lock().expect("opening registry");
    map.retain(|_, slot| slot.strong_count() > 0);
    if let Some(existing) = map.get(account).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    map.insert(account.into(), Arc::downgrade(&lock));
    lock
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Slot {
    pub mode: PositionMode,
    pub budget: f64,
}
impl Slot {
    pub(super) fn of(r: &Research, hedge: bool, budget: f64) -> Result<Option<Self>> {
        ensure!(budget.is_finite() && budget > 0., "逐仓预算无效");
        Ok(
            (MarginMode::execution(r.exchange.parse()?, &r.profile)? == Some(MarginMode::Isolated))
                .then_some(Self {
                    mode: PositionMode::required(hedge),
                    budget,
                }),
        )
    }
}

#[derive(Default, Debug)]
pub(super) struct Peers {
    // Wire format used by the exact venue, never a prefix or substring.
    pub symbols: Vec<String>,
    reserved: f64,
}

impl Peers {
    pub(super) async fn plan(
        c: &mut SqliteConnection,
        account: &Account,
        run: &Research,
        switching: bool,
    ) -> Result<(Option<Slot>, Self)> {
        let (job, sim) = run.execution()?;
        let slot = Slot::of(run, job.strategy.hedge, sim.capital)?;
        let others = Self::read(c, account, &run.symbol, slot, None, switching).await?;
        Ok((slot, others))
    }

    async fn read(
        c: &mut SqliteConnection,
        account: &Account,
        symbol: &str,
        slot: Option<Slot>,
        current: Option<&str>,
        switching: bool,
    ) -> Result<Self> {
        let venue = account.exchange.parse::<Venue>()?;
        let own = venue.contract(symbol)?;
        let rows: Vec<(String, String, Option<Json<Slot>>, bool)> = sqlx::query_as(
            "SELECT t.symbol,t.state,t.isolation,
             EXISTS(SELECT 1 FROM desk_mode_switches s WHERE s.task_id=t.id)
             FROM desk_tasks t WHERE t.account_id=? AND t.remote=1 AND t.id IS NOT ?
             AND t.state IN ('starting','running','reconcile') ORDER BY t.id",
        )
        .bind(&account.id)
        .bind(current)
        .fetch_all(c)
        .await?;
        let mut peers = Self::default();
        for (name, state, other, transition) in rows {
            let wire = venue.contract(&name)?;
            ensure!(
                wire != own,
                "{} 的 {} 已有运行中或待对账任务",
                account.label,
                symbol
            );
            let (Some(slot), Some(Json(other))) = (slot, other) else {
                anyhow::bail!("该账户已有任务，只有不同合约且均为逐仓的任务可并行")
            };
            ensure!(
                slot.mode == other.mode && !switching && !(state == "starting" && transition),
                "同账户并行任务须使用相同持仓模式，不能同时切换单向或双向"
            );
            ensure!(
                other.budget.is_finite() && other.budget > 0.,
                "无法核对其他逐仓任务预算"
            );
            peers.reserved += other.budget;
            // Until activation a task cannot own an exchange position.
            if state != "starting" {
                peers.symbols.push(wire);
            }
        }
        Ok(peers)
    }

    pub(super) fn any(&self) -> bool {
        self.reserved > 0.
    }
    pub(super) async fn for_task(db: &Store, account: &Account, task: &Task) -> Result<Self> {
        if task.isolation.is_none() {
            return Ok(Self::default());
        }
        Self::in_transaction(&mut *db.app.acquire().await?, account, task).await
    }
    pub(super) async fn in_transaction(
        c: &mut SqliteConnection,
        account: &Account,
        task: &Task,
    ) -> Result<Self> {
        if task.isolation.is_none() {
            return Ok(Self::default());
        }
        ensure!(
            task.account_id == account.id && task.remote,
            "逐仓账户或任务不符"
        );
        Self::read(
            c,
            account,
            &task.symbol,
            task.isolation.as_deref().copied(),
            Some(&task.id),
            false,
        )
        .await
    }

    // The exchange already subtracts used margin from available cash. Cap by
    // remaining equity separately, so the same margin isn't subtracted twice.
    fn balance(&self, available: f64, equity: Option<f64>, capital: f64) -> Result<()> {
        ensure!(
            capital.is_finite() && capital > 0. && capital <= available,
            "本次资金预算超出账户可用余额"
        );
        if self.reserved > 0. {
            ensure!(
                equity.is_some_and(|n| n.is_finite() && self.reserved + capital <= n),
                "逐仓合计预算超出账户权益，其他任务已预留 {} USDT",
                self.reserved
            );
        }
        Ok(())
    }
    pub(super) fn cached(&self, a: &Account, capital: f64) -> Result<()> {
        let data = &a.snapshot.as_ref().context("请先核验交易所账户")?.0;
        self.balance(
            data["available"].as_f64().context("请先核对可用余额")?,
            data["equity"].as_f64(),
            capital,
        )?;
        self.flat(data)
    }
    pub(super) fn flat(&self, data: &Value) -> Result<()> {
        ensure!(
            data["positions"]
                .as_array()
                .is_some_and(|rows| rows.iter().all(|row| row["symbol"]
                    .as_str()
                    .is_some_and(|s| self.symbols.iter().any(|p| p == s))
                    && (row["margin"].is_null() || row["margin"] == "isolated"))),
            "请先核对账户现有仓位，启动合约须空仓，其他仓位须属于已登记的逐仓任务"
        );
        Ok(())
    }
    pub(super) fn available(&self, s: &Snapshot, capital: f64) -> Result<()> {
        self.balance(s.available, s.equity, capital)
    }
    pub(super) fn project(&self, s: &mut Snapshot) -> Result<()> {
        if self.reserved > 0. {
            ensure!(
                s.positions
                    .iter()
                    .all(|p| p.margin != Some(MarginMode::Crossed)),
                "逐仓并行账户出现全仓持仓，请核对保证金模式"
            );
        }
        s.positions.retain(|p| !self.symbols.contains(&p.symbol));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolated_openings_share_one_queue_per_account() {
        let first = opening("isolated-demo-one");
        let lease = first.try_lock().unwrap();
        let second = opening("isolated-demo-one");
        assert!(second.try_lock().is_err());
        assert!(opening("isolated-demo-two").try_lock().is_ok());
        drop(lease);
        assert!(second.try_lock().is_ok());
    }

    #[test]
    fn isolated_slot_uses_effective_contract_margin_and_both_budget_limits() -> Result<()> {
        for venue in [Venue::Gate, Venue::Binance, Venue::Okx, Venue::Bitget] {
            for (code, expected) in [
                ("isolated", MarginMode::Isolated),
                ("crossed", MarginMode::Crossed),
            ] {
                assert_eq!(
                    MarginMode::execution(venue, &json!({"margin_mode":code}))?,
                    Some(expected)
                );
            }
        }
        assert_eq!(MarginMode::execution(Venue::Gate, &json!({}))?, None);
        let peers = Peers {
            reserved: 600.,
            symbols: vec!["BTC_USDT".into()],
        };
        peers.balance(700., Some(1000.), 400.)?;
        assert!(peers.balance(700., Some(1000.), 401.).is_err());
        assert!(peers.balance(100., Some(1000.), 101.).is_err());
        assert!(peers.balance(700., None, 100.).is_err());
        Ok(())
    }
}
