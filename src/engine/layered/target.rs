//! Reprice a passive exit only on a change in tick. A new tick loses queue
//! priority, including when the minimum cash target expires.
use super::{Decisions, outward};
use crate::strategy::layers::Deferral;
use anyhow::{Result, ensure};

#[derive(Clone, Copy)]
pub(crate) struct NetPosition {
    pub side: f64,
    pub average: f64,
    pub qty: f64,
    pub carry_per_unit: f64,
}
impl NetPosition {
    fn price(&self, d: &Decisions<'_>, nominal: f64, cash_goal: f64) -> Result<f64> {
        let side = self.side;
        let avg = self.average;
        let goal = d
            .cfg
            .protection
            .min_net_bps
            .max(cash_goal / self.qty / avg * 10000.);
        let mut price = avg * (1. + side * nominal * 1e-4);
        if goal > 0. {
            let net = (avg * (1. + side * (d.fee + goal * 1e-4)) + side * self.carry_per_unit)
                / (1. - side * d.fee);
            if side * (net - price) > 0. {
                price = net;
            }
        }
        let rounded = outward(price, side, d.cfg.context.tick_size);
        ensure!(
            rounded > 0. && rounded.is_finite(),
            "净收益保护价无效，无法挂单"
        );
        Ok(rounded)
    }
    pub fn defer(&self, d: &Decisions<'_>, price: f64, stop: f64, rule: &Deferral) -> bool {
        let edge = (self.side * (price - self.average)
            - d.fee * (self.average + price)
            - self.carry_per_unit
            - price * (d.spread + d.slippage))
            / self.average
            * 10000.;
        (rule.lower_bps..=rule.upper_bps).contains(&edge)
            && self.side * (price - stop) > self.average * d.cfg.risk.min_stop_gap
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Passive {
    pub level: f64,
    pub posted: f64,
    nominal: f64,
    cash_goal: f64,
    relax_at: Option<f64>,
}
impl Passive {
    pub fn post(
        d: &Decisions<'_>,
        held: NetPosition,
        at: f64,
        nominal: f64,
        pilot: bool,
    ) -> Result<Option<Self>> {
        if nominal <= 0. {
            return Ok(None);
        }
        let p = &d.cfg.protection;
        let cash_goal = (if pilot { p.pilot_net } else { p.added_net }) * d.sizing.target_factor;
        let relax_at =
            (pilot && p.relax_secs > 0 && cash_goal > 0.).then_some(at + f64::from(p.relax_secs));
        Ok(Some(Self {
            nominal,
            cash_goal,
            relax_at,
            level: held.price(d, nominal, cash_goal)?,
            posted: at,
        }))
    }
    pub fn refresh(
        &mut self,
        d: &Decisions<'_>,
        held: NetPosition,
        now: f64,
        settled: Option<f64>,
    ) -> Result<()> {
        let relax = self.relax_at.is_some_and(|t| now >= t);
        let changed = if relax {
            self.cash_goal = 0.;
            self.relax_at = None;
            now
        } else if let Some(t) = settled {
            t
        } else {
            return Ok(());
        };
        let new = held.price(d, self.nominal, self.cash_goal)?;
        if self.level != new {
            self.posted = self.posted.max(changed);
            self.level = new;
        }
        Ok(())
    }
    pub fn executable(
        &self,
        d: &Decisions<'_>,
        side: f64,
        previous: Option<f64>,
        bar: [f64; 4],
    ) -> bool {
        let [at, price, opened, _] = bar;
        let step = f64::from(d.cfg.context.interval);
        let visible = self.posted + f64::from(d.cfg.costs.simulation.latency_secs);
        // A verified trade has an exact time. A K-line only certifies
        // a crossing if the entire consecutive window followed posting.
        let covered = match previous {
            Some(prev) => at - step >= visible && at - prev == step && opened >= visible,
            None => at > self.posted && at >= visible,
        };
        covered && side * (price - self.level) > self.level * d.cfg.costs.limit_buffer_bps * 1e-4
    }
}
