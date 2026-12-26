//! Submission visibility used by both historical and streaming paper fills.
//! Evaluate signals after filling visible orders, even at equal timestamps.
use super::{Account, Bar, Job, Receipt, Result, simulate_visible};
use crate::engine::Order;

#[derive(Default)]
pub(crate) struct PaperBook(std::collections::BTreeMap<u64, i64>);
impl PaperBook {
    pub fn fill(
        &self,
        account: &Account,
        job: &Job,
        mut bar: Bar,
        ms: i64,
        volume: Option<f64>,
    ) -> Result<Vec<Receipt>> {
        if account.orders().next().is_none() {
            return Ok(vec![]);
        }
        if let Some(units) = volume {
            let lots = (units / job.instrument.units() + 1e-9).floor() as i64;
            if lots <= 0 {
                return Ok(vec![]);
            }
            bar.liquidity_lots = Some(lots);
        }
        let delay = i64::from(job.simulation.latency_secs) * 1000;
        simulate_visible(account, job, bar, ms / 1000, bar.close, |key| {
            self.0.get(&key).is_some_and(|at| *at + delay <= ms)
        })
    }

    pub fn track(&mut self, account: &Account, ms: i64, orders: &[Order]) {
        self.0.retain(|id, _| account.orders().any(|o| o.id == *id));
        for o in orders {
            self.0.insert(o.id, ms);
        }
    }
}
