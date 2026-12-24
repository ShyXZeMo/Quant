//! A venue settles one net leg per side. Its constituent entries have their
//! own risk, clock, peak and reduction state. Quantities remain integer lots.
use super::{Account, Action, Order, Position, Receipt, money, sizing::Inputs};
use crate::{config::Job, domain::Side};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    pub id: u64,
    pub position: Position,
    pub risk_per_unit: f64,
}

pub(super) fn increase(parts: &mut Vec<Part>, job: &Job, order: &Order, r: &Receipt) {
    if order.filled == 0 {
        parts.push(Part {
            id: order.id,
            position: Position::default(),
            risk_per_unit: 0.,
        });
    }
    let idx = parts.len() - 1;
    let part = &mut parts[idx];
    let p = &mut part.position;
    p.increase(job, order, r);
    p.fees = money(p.fees + r.fee);
    p.adds = idx as u16;
    part.risk_per_unit = p.avg
        * (order.stop_pct.unwrap_or_default() / 100.
            + 2. * job.simulation.fee()
            + job.simulation.slippage_bps / 10000.);
}

pub(super) fn decrease(
    parts: &mut [Part],
    job: &Job,
    order: &Order,
    r: &Receipt,
    p: &mut Position,
    sequence: &mut u32,
    daily: &mut u32,
) -> Result<f64> {
    let mut remaining = r.lots;
    let mut realized = 0.;
    ensure!(
        parts
            .iter()
            .filter(|x| order.part.is_none_or(|id| x.id == id))
            .map(|x| x.position.lots)
            .sum::<i64>()
            >= r.lots,
        "分仓可减数量不足"
    );
    for item in parts
        .iter_mut()
        .filter(|x| order.part.is_none_or(|id| x.id == id))
    {
        let lot = &mut item.position;
        if remaining == 0 || lot.lots == 0 {
            continue;
        }
        let qty = remaining.min(lot.lots);
        let profit = (r.price - lot.avg) * order.side.sign() * qty as f64 * job.instrument.units();
        realized += profit;
        let cost = r.fee * qty as f64 / r.lots as f64;
        lot.banked += profit;
        lot.fees += cost;
        lot.lots -= qty;
        remaining -= qty;
        if lot.lots == 0 {
            if lot.banked - lot.fees - lot.funding > 0. {
                *daily = 0;
                *sequence = 0;
            } else {
                *daily = daily.saturating_add(1);
                *sequence = sequence.saturating_add(1);
            }
        }
    }
    p.lots -= r.lots;
    if p.lots > 0 {
        p.avg = parts
            .iter()
            .map(|x| x.position.avg * x.position.lots as f64)
            .sum::<f64>()
            / p.lots as f64;
    }
    Ok(money(realized))
}

impl Inputs<'_> {
    pub(super) fn cap_by_risk(
        &self,
        account: &Account,
        side: Side,
        entry: f64,
        stop: Option<f64>,
        target_lots: f64,
    ) -> Option<i64> {
        let cfg = self.job.strategy.execution.as_ref()?.lots.as_ref()?;
        let parts = &account.legs[side.index()].parts;
        let unit = self.job.instrument.units();
        let fee = self.job.simulation.fee();
        let mut scale = self.grade;
        if let Some(first) = parts.first() {
            let initial = &first.position;
            let most_recent = parts.last()?.position.last_add;
            let px = self.bar.close * (1. - side.sign() * self.job.simulation.friction());
            let profit = |v: f64| {
                initial.pnl(side, v, unit)
                    - v * initial.lots as f64 * unit * fee
                    - initial.fees
                    - initial.funding
            };
            if initial.lots == 0
                || ((self.bar.visible() - most_recent) as f64) < cfg.add_interval_minutes * 60.
                || profit(px).min(profit(self.bar.mark())) <= 0.
            {
                return None;
            }
            scale *= cfg.add_scale;
        }
        if account.loss_sequence >= cfg.loss_limit {
            scale *= cfg.loss_scale;
        }
        let total = account.equity(self.bar.mark(), unit) * cfg.risk_pct / 100.;
        let used = account
            .legs
            .iter()
            .flat_map(|leg| &leg.parts)
            .map(|p| p.position.lots as f64 * unit * p.risk_per_unit)
            .sum::<f64>();
        let rate = |d: f64| d / 100. + 2. * fee + self.job.simulation.slippage_bps / 10000.;
        let pending = account
            .orders()
            .filter(|o| matches!(o.action, Action::Open | Action::Add))
            .map(|o| o.remaining() as f64 * unit * entry * rate(o.stop_pct.unwrap_or_default()))
            .sum::<f64>();
        let room = (total - used - pending)
            .min(total * cfg.lot_risk_fraction * scale)
            .max(0.);
        let limit = room / (unit * entry * rate(stop?));
        Some(((target_lots * scale).min(limit) + 1e-8).floor() as i64)
    }
}
