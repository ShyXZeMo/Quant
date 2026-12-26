//! Execution adapters return receipts only. The decision engine owns all state changes.
pub mod credentials;
mod paper;
pub(crate) use paper::PaperBook;
pub mod private;
pub mod public;
pub mod venue;
use crate::{
    config::Job,
    domain::Bar,
    engine::{Account, Engine, Receipt, Step, money},
    strategy::Plan,
};
use anyhow::{Result, ensure};

/// A signal cannot fill at the close which generated it. A late publication skips
/// every open before its visibility time, even if the exchange timestamp is older.
pub fn simulate(account: &Account, job: &Job, bar: Bar) -> Result<Vec<Receipt>> {
    let open_time = bar.ts - i64::from(job.data.interval_secs);
    simulate_at(account, job, bar, open_time, bar.open)
}
pub(crate) fn simulate_at(
    account: &Account,
    job: &Job,
    bar: Bar,
    open_time: i64,
    price_at: f64,
) -> Result<Vec<Receipt>> {
    simulate_visible(account, job, bar, open_time, price_at, |_| true)
}
pub(crate) fn simulate_visible(
    account: &Account,
    job: &Job,
    bar: Bar,
    open_time: i64,
    price_at: f64,
    eligible: impl Fn(u64) -> bool,
) -> Result<Vec<Receipt>> {
    let mut remaining = bar.liquidity_lots.unwrap_or(i64::MAX);
    let mut receipts = Vec::new();
    let mut orders: Vec<_> = account.orders().collect();
    orders.sort_by_key(|o| (o.action.increase(), o.id));
    let mut interim = (orders.len() > 1).then(|| account.clone());
    for order in orders {
        if remaining == 0
            || !eligible(order.id)
            || order.visible_at + i64::from(job.simulation.latency_secs) > open_time
        {
            continue;
        }
        let mut lots = remaining
            .min(order.remaining())
            .min(job.simulation.max_fill_lots.unwrap_or(i64::MAX));
        let sign = if order.buy() { 1. } else { -1. };
        let price = job.instrument.round_price(
            price_at * (1. + sign * job.simulation.friction()),
            order.buy(),
        );
        ensure!(price > 0., "成交价格小于合约步长");
        if order.action.increase() {
            let book = interim.as_ref().unwrap_or(account);
            let (free, room) = book.capacity(job, order.side, price_at, false);
            let requirement = price / job.strategy.leverage as f64
                + price * job.simulation.fee()
                + (price - price_at).abs();
            let affordable = job.instrument.lots_for(free, requirement);
            lots = lots
                .min(affordable)
                .min(job.instrument.lots_for(room, price));
            if lots == 0 {
                continue;
            }
        }
        let fee = money(price * lots as f64 * job.instrument.units() * job.simulation.fee());
        let receipt = Receipt {
            order_id: order.id,
            at: open_time,
            visible_at: open_time,
            price,
            lots,
            fee,
        };
        if let Some(book) = interim.as_mut() {
            book.apply(job, &receipt, open_time)?;
        }
        receipts.push(receipt);
        remaining -= lots;
    }
    Ok(receipts)
}

pub fn replay_step(engine: &mut Engine, job: &Job, plan: &Plan, bar: Bar) -> Result<Step> {
    let fills = simulate(&engine.account, job, bar)?;
    engine.advance(job, plan, bar, &fills)
}
