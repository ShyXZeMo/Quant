//! Decisions on one open basket. Only the observed entry, the most recent
//! settlement and the next individual reduction can enter these methods.
//! The clock and the source of receipts are intentionally external.
use super::{Decisions, Entry, NetPosition, Passive, Plan, Reserve};
use crate::{
    domain::Side,
    engine::{Action, Order, Reason},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(crate) struct History {
    loss_at: [Option<f64>; 2],
    day: i64,
    streak: u32,
}

impl History {
    pub fn plan(
        &self,
        d: &Decisions<'_>,
        e: &Entry,
        at: f64,
        cash: f64,
    ) -> Result<Result<Plan, &'static str>> {
        let cap = d.cfg.risk.daily_losses;
        if cap > 0 && self.day == (at / 86400.) as i64 && self.streak >= cap {
            return Ok(Err("日内连续亏损暂停"));
        }
        let age = self.loss_at[usize::from(e.side > 0)].map_or(1e20, |t| at - t);
        let Some(plan) = d.pilot(e, cash, age)? else {
            return Ok(Err("可用保证金或风险预算不足"));
        };
        let side = f64::from(e.side);
        let held = NetPosition {
            side,
            average: d.execution_price(e.quote, side),
            qty: plan.first as f64 * d.lot,
            carry_per_unit: 0.,
        };
        if Passive::post(d, held, at, plan.choices.pilot_bps, true).is_err() {
            return Ok(Err("按合约手数取整后无法设置净收益保护价"));
        }
        Ok(Ok(plan))
    }
    pub fn settle(&mut self, side: i8, at: f64, before: f64, after: f64) {
        let day = (at / 86400.) as i64;
        if day != self.day {
            self.day = day;
            self.streak = 0;
        }
        if after < before {
            self.streak += 1;
            self.loss_at[usize::from(side > 0)] = Some(at);
        } else {
            self.streak = 0;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Reference {
    pub entry: Entry,
    pub stop_at: f64,
    pub stop: f64,
    pub units: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Basket {
    pub reference: Reference,
    pub plan: Plan,
    pub equity: f64,
    pub pilot_price: f64,
    pub bought: i64,
    pub sold: i64,
    pub value: f64,
    pub stage: u8,
    pub nominal: f64,
    pub last_fill: f64,
    pub limit: Option<Passive>,
    pub wait: Option<Wait>,
    pub releasing: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Wait {
    pub price: f64,
    pub expires: f64,
}

impl Basket {
    pub fn new(reference: Reference, plan: Plan, equity: f64) -> Self {
        Self {
            reference,
            nominal: plan.choices.pilot_bps,
            plan,
            equity,
            pilot_price: 0.,
            bought: 0,
            sold: 0,
            value: 0.,
            stage: 0,
            last_fill: 0.,
            limit: None,
            wait: None,
            releasing: false,
        }
    }
    pub fn dir(&self) -> f64 {
        f64::from(self.reference.entry.side)
    }
    pub fn open(&self) -> i64 {
        self.bought - self.sold
    }
    pub fn net(&self, d: &Decisions<'_>, paid: f64, delta: f64) -> NetPosition {
        let qty = self.bought as f64 * d.lot;
        NetPosition {
            side: self.dir(),
            average: self.value / qty,
            qty,
            carry_per_unit: paid / qty + self.dir() * delta,
        }
    }
    /// A basket changes size only on a confirmed, aggregated receipt. Neither
    /// a signal nor an order acknowledgement consumes a level of allocation.
    pub fn record(
        &mut self,
        d: &Decisions<'_>,
        at: f64,
        change: i64,
        value: f64,
    ) -> Result<Action> {
        ensure!(
            change != 0 && value > 0. && value.is_finite() && at >= self.last_fill,
            "分仓回执的数量、金额或时序无效"
        );
        let action = if change > 0 {
            ensure!(
                self.sold == 0
                    && !self.releasing
                    && self.stage < 2
                    && change <= self.plan.lots - self.bought,
                "分仓成交数量或档位异常"
            );
            ensure!(
                self.value + value <= d.cfg.context.cap + 1e-6,
                "成交名义金额已经越过配置上限，停止执行"
            );
            self.value += value;
            self.bought += change;
            if self.bought == change {
                self.pilot_price = value / (change as f64 * d.lot);
                Action::Open
            } else {
                self.stage += 1;
                self.nominal = if self.stage == 1 {
                    self.plan.choices.add_bps
                } else {
                    self.plan.choices.deep_bps
                };
                Action::Add
            }
        } else {
            ensure!(change >= -self.open(), "减仓数量超过已确认持仓");
            self.sold -= change;
            if self.open() == 0 {
                Action::Close
            } else {
                Action::Reduce
            }
        };
        self.last_fill = at;
        Ok(action)
    }
    pub fn post(
        &mut self,
        d: &Decisions<'_>,
        held: NetPosition,
        at: f64,
        pilot: bool,
    ) -> Result<()> {
        self.limit = Passive::post(d, held, at, self.nominal, pilot)?;
        Ok(())
    }
    fn depth(&self, d: &Decisions<'_>) -> Option<f64> {
        if self.releasing || self.bought >= self.plan.lots {
            return None;
        }
        let c = &self.plan.choices;
        match self.stage {
            0 if c.add_lots > 0 => Some(c.pullback),
            1 if c.deep_lots > 0 => d.cfg.allocation.deep_pullback,
            _ => None,
        }
    }
    pub fn tracking(&self, d: &Decisions<'_>) -> bool {
        self.limit.is_some() || self.depth(d).is_some()
    }
    pub fn pullback_due(&self, d: &Decisions<'_>, at: f64, quote: f64) -> bool {
        self.depth(d).is_some_and(|depth| {
            at > self.reference.stop_at
                && at >= self.last_fill + f64::from(d.cfg.allocation.delay_secs)
                && self.dir() * (quote - self.pilot_price) <= -depth * self.pilot_price
        })
    }
    /// None means wait. Some(0) consumes the opportunity but submits nothing.
    pub fn addition(
        &mut self,
        d: &Decisions<'_>,
        at: f64,
        quote: f64,
        mark: f64,
        net: NetPosition,
        prior: impl FnOnce(f64) -> Result<f64>,
    ) -> Result<Option<i64>> {
        if !self.pullback_due(d, at, quote) {
            return Ok(None);
        }
        let a = &d.cfg.allocation;
        let deep = self.stage == 1;
        if !deep && !d.cfg.pullback_rules.is_empty() {
            let price = prior(at - f64::from(a.lookback_secs))?;
            let adverse = -self.dir() * (quote / price - 1.) * 10000.;
            self.plan.choices = d
                .rules
                .pullback(d.cfg, self.plan.choices.clone(), adverse)?;
        }
        let q = Reserve {
            quote,
            mark,
            stop: self.reference.stop,
            equity: self.equity,
            held_lots: self.bought,
            value: self.value,
            pilot_price: self.pilot_price,
            funding: net.carry_per_unit * self.bought as f64 * d.lot,
        };
        let mut size = d.addition(&self.plan, &self.reference.entry, &q, deep);
        if size > 0 {
            let add = size as f64 * d.lot;
            let qty = net.qty + add;
            let held = NetPosition {
                side: net.side,
                average: (self.value + d.execution_price(quote, net.side) * add) / qty,
                qty,
                carry_per_unit: q.funding / qty,
            };
            let target = if deep {
                self.plan.choices.deep_bps
            } else {
                self.plan.choices.add_bps
            };
            if Passive::post(d, held, at, target, false).is_err() {
                size = 0;
            }
        }
        if size == 0 {
            self.stage = 2;
        }
        Ok(Some(size))
    }
    pub fn target(
        &mut self,
        d: &Decisions<'_>,
        held: NetPosition,
        bar: [f64; 4],
        previous: Option<f64>,
        settled: Option<f64>,
    ) -> Result<Option<Passive>> {
        let side = self.dir();
        let Some(limit) = self.limit.as_mut() else {
            return Ok(None);
        };
        limit.refresh(d, held, bar[0], settled)?;
        Ok(limit.executable(d, side, previous, bar).then_some(*limit))
    }
    pub fn reduction(&mut self, units: i64) -> Result<i64> {
        ensure!(
            units > 0 && units <= self.reference.units,
            "参照退出数量无效"
        );
        self.releasing = true;
        self.limit = None;
        let total =
            (i128::from(units) * i128::from(self.bought) / i128::from(self.reference.units)) as i64;
        ensure!(total >= self.sold, "参照退出数量倒退");
        Ok(total - self.sold)
    }
    pub fn defer(
        &mut self,
        d: &Decisions<'_>,
        net: NetPosition,
        at: f64,
        price: f64,
    ) -> Result<bool> {
        let Some(rule) = &d.cfg.protection.defer else {
            return Ok(false);
        };
        if !net.defer(d, price, self.reference.stop, rule) {
            return Ok(false);
        }
        self.wait = Some(Wait {
            price,
            expires: at + f64::from(rule.max_secs),
        });
        self.limit = Passive::post(d, net, at, rule.target_bps, false)?;
        Ok(true)
    }
    pub fn expired(&self, d: &Decisions<'_>, at: f64, quote: f64) -> bool {
        let (Some(wait), Some(rule)) = (self.wait, d.cfg.protection.defer.as_ref()) else {
            return false;
        };
        at >= wait.expires
            || self.dir() * (quote - wait.price) < -rule.adverse_bps * 1e-4 * wait.price
            || self.dir() * (quote - self.reference.stop) <= 0.
    }
    pub fn exit_reason(&self, lots: i64) -> Reason {
        if lots == self.open() {
            Reason::Rule
        } else {
            Reason::Reduction
        }
    }
}

impl Reference {
    pub fn side(&self) -> Side {
        if self.entry.side > 0 {
            Side::Long
        } else {
            Side::Short
        }
    }
}

impl Basket {
    pub fn order(&self, id: u64, requested: f64, change: i64, reason: Reason) -> Order {
        let action = if change > 0 {
            if self.bought == 0 {
                Action::Open
            } else {
                Action::Add
            }
        } else if -change == self.open() {
            Action::Close
        } else {
            Action::Reduce
        };
        Order {
            id,
            signal_at: requested as i64,
            visible_at: requested.ceil() as i64,
            action,
            side: self.reference.side(),
            reason,
            lots: change.abs(),
            filled: 0,
            budget_lots: self.plan.lots,
            stop_pct: None,
            take_pct: None,
            part: None,
            intent: None,
        }
    }
}
