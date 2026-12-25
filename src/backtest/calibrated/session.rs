use super::{
    account::Balance,
    broker::Fill as Receipt,
    input::{Instruction, Tape},
    journal::{Journal, Leg, Limit, Trade},
};
use crate::{
    domain::Side,
    engine::{
        Action, Fill, Order, Reason,
        layered::{Decisions, NetPosition, Passive, Plan, Reserve},
    },
};
use anyhow::{Result, ensure};

pub(super) struct Session<'a> {
    pub d: Decisions<'a>,
    pub tape: Tape,
    pub account: Balance,
    pub journal: Journal,
    pub until: f64,
    pub cursor: usize,
    pub last: f64,
    pub basis: f64,
}
struct Position<'a> {
    row: &'a Instruction,
    plan: Plan,
    log: Trade,
    pilot_price: f64,
    bought: i64,
    sold: i64,
    value: f64,
}
impl Position<'_> {
    fn dir(&self) -> f64 {
        f64::from(self.row.entry.side)
    }
    fn open(&self) -> i64 {
        self.bought - self.sold
    }
    fn net_position(&self, s: &Session<'_>, at: f64) -> NetPosition {
        let qty = self.bought as f64 * s.d.lot;
        let carry = s.account.funds / qty + self.dir() * s.tape.funding.delta(s.last, at);
        NetPosition {
            side: self.dir(),
            average: self.value / qty,
            qty,
            carry_per_unit: carry,
        }
    }
}

impl Session<'_> {
    fn lag(&self) -> f64 {
        f64::from(self.d.cfg.costs.simulation.latency_secs)
    }

    fn book(
        &mut self,
        p: &mut Position<'_>,
        requested: f64,
        change: i64,
        receipt: Receipt,
        reason: Reason,
    ) -> Result<()> {
        let dir = p.dir();
        let units = change.unsigned_abs() as f64 * self.d.lot;
        let price = receipt.value / units;
        let liquidated = reason == Reason::Maintenance;
        let realized = if liquidated {
            p.log.liquidated = true;
            -self
                .account
                .point(receipt.at, price, price, self.basis)
                .cash
        } else if change < 0 {
            dir * (price - self.basis) * units
        } else {
            0.
        };
        let action = if change > 0 {
            p.value += receipt.value;
            p.bought += change;
            self.basis = p.value / (p.bought as f64 * self.d.lot);
            ensure!(
                p.value <= self.d.cfg.context.cap + 1e-6,
                "成交名义金额已经越过配置上限，停止回放"
            );
            if p.log.legs.is_empty() {
                p.pilot_price = price;
                Action::Open
            } else {
                Action::Add
            }
        } else {
            p.sold -= change;
            if p.open() == 0 {
                Action::Close
            } else {
                Action::Reduce
            }
        };
        ensure!(
            change != 0 && p.open() >= 0 && p.bought <= p.plan.lots,
            "分仓成交数量异常"
        );
        self.cursor = receipt.next;
        self.last = receipt.at;
        let b = &mut self.account;
        let fee = if liquidated {
            0.
        } else {
            receipt.value * self.d.fee
        };
        b.fees += fee;
        let direction = if change > 0 { dir } else { -dir };
        b.cash -= direction * receipt.value + fee;
        b.lots = p.open() * i64::from(p.row.entry.side);
        if liquidated {
            b.cash = 0.;
        }
        let mark = self.tape.marks.known(receipt.at)?[1];
        let healthy = b.check(receipt.at, mark, self.basis);
        self.journal.flush_extrema(b)?;
        let point = b.point(receipt.at, mark, price, self.basis);
        let lots = change.abs();
        let side = if dir > 0. { Side::Long } else { Side::Short };
        let id = self.journal.sequence + 1;
        let order = Order {
            id,
            signal_at: requested as i64,
            visible_at: requested.ceil() as i64,
            action,
            side,
            reason,
            lots,
            filled: 0,
            budget_lots: p.plan.lots,
            stop_pct: None,
            take_pct: None,
            part: None,
            intent: None,
        };
        let fill = Fill {
            order_id: id,
            signal_at: order.signal_at,
            at: point.ts,
            visible_at: point.visible_at,
            action,
            side,
            reason,
            lots,
            remaining: 0,
            units,
            price,
            fee,
            realized,
            trade_net: (p.open() == 0).then_some(b.cash - p.log.equity_before),
            cash: point.cash,
        };
        self.journal.record(point, order, fill)?;
        p.log.legs.push(Leg {
            requested,
            at: receipt.at,
            change,
            value: receipt.value,
            fallback: receipt.fallback,
            reason,
        });
        if !healthy && p.open() > 0 {
            self.liquidate(p, receipt.at, mark)?;
        }
        Ok(())
    }
    fn liquidate(&mut self, p: &mut Position<'_>, at: f64, mark: f64) -> Result<()> {
        let value = p.open() as f64 * self.d.lot * mark;
        self.book(
            p,
            at,
            -p.open(),
            Receipt {
                at,
                value,
                next: self.cursor,
                fallback: false,
            },
            Reason::Maintenance,
        )
    }

    fn advance(&mut self, p: &mut Position<'_>, at: f64) -> Result<bool> {
        if let Some((t, mark)) = self
            .account
            .advance(&mut self.tape, self.last, at, self.basis)?
        {
            self.liquidate(p, t, mark)?;
            return Ok(false);
        }
        self.journal.flush_extrema(&mut self.account)?;
        self.last = at;
        Ok(true)
    }

    fn post(
        &self,
        p: &Position<'_>,
        at: f64,
        nominal: f64,
        first: bool,
    ) -> Result<Option<Passive>> {
        Passive::post(&self.d, p.net_position(self, at), at, nominal, first)
    }

    fn target(
        &mut self,
        p: &mut Position<'_>,
        limit: &mut Passive,
        bar: [f64; 4],
        prev: f64,
        checked: &mut usize,
    ) -> Result<bool> {
        let at = bar[0];
        let funding = &self.tape.funding;
        let n = funding.through(at);
        let settled = (n > *checked).then(|| funding.0[n - 1][0]);
        *checked = n;
        limit.refresh(&self.d, p.net_position(self, at), at, settled)?;
        if !limit.executable(&self.d, p.dir(), prev, bar) {
            return Ok(false);
        }
        if self.advance(p, at)? {
            p.log.limit = Some(Limit {
                posted: limit.posted,
                at,
                price: limit.level,
                observed: bar[1],
            });
            let value = p.open() as f64 * self.d.lot * limit.level;
            self.book(
                p,
                limit.posted,
                -p.open(),
                Receipt {
                    at,
                    value,
                    next: self.cursor,
                    fallback: false,
                },
                Reason::NetTarget,
            )?;
        }
        Ok(true)
    }

    /// Only the execution adapter knows about the cancellation boundary.
    fn try_add(
        &mut self,
        p: &mut Position<'_>,
        at: f64,
        quote: f64,
        deep: bool,
        deadline: f64,
    ) -> Result<bool> {
        let mark = self.tape.marks.known(at)?[1];
        let q = Reserve {
            quote,
            mark,
            stop: p.row.stop,
            equity: p.log.equity_before,
            held_lots: p.bought,
            value: p.value,
            pilot_price: p.pilot_price,
            funding: p.net_position(self, at).carry_per_unit * p.bought as f64 * self.d.lot,
        };
        if !deep && !self.d.cfg.pullback_rules.is_empty() {
            let back = at - f64::from(self.d.cfg.allocation.lookback_secs);
            let prior = self.tape.bars.known(back)?[1];
            let adverse = -p.dir() * (quote / prior - 1.) * 10000.;
            let choices = self
                .d
                .rules
                .pullback(self.d.cfg, p.plan.choices.clone(), adverse)?;
            p.log.tags = choices.tags.clone();
            p.plan.choices = choices;
        }
        let size = self.d.addition(&p.plan, &p.row.entry, &q, deep);
        if size == 0 || at + self.lag() >= deadline {
            return Ok(false);
        }
        let fill = self.tape.market(
            &self.d,
            at + self.lag(),
            p.dir(),
            size as f64 * self.d.lot,
            self.cursor,
            self.until,
        )?;
        let Some(fill) = fill.filter(|f| f.at < deadline) else {
            return Ok(false);
        };
        if self.advance(p, fill.at)? {
            self.book(p, at, size, fill, Reason::Pullback)?;
        }
        Ok(true)
    }

    /// Walk forward once. No later price can classify an order already closed.
    fn manage(&mut self, p: &mut Position<'_>) -> Result<()> {
        let end = p
            .row
            .releases
            .first()
            .map_or(self.until, |r| r.at.min(self.until));
        let mut stage = 0;
        let mut limit = self.post(p, self.last, p.log.target_bps, true)?;
        let mut checked = self.tape.funding.through(self.last);
        let mut i = self.tape.bars.upper(self.last)?;
        let mut previous = self.tape.bars.known(self.last)?[0];
        while i < self.tape.bars.len && p.open() > 0 {
            let [t, c, o, opening, ..] = self.tape.bars.row(i)?;
            let bar = [t, c, o, opening];
            let [at, quote, ..] = bar;
            if at >= end {
                break;
            }
            let a = &self.d.cfg.allocation;
            let c = &p.plan.choices;
            let depth = match stage {
                0 if c.add_lots > 0 => Some(c.pullback),
                1 if c.deep_lots > 0 => a.deep_pullback,
                _ => None,
            };
            if limit.is_none() && (depth.is_none() || p.bought >= p.plan.lots) {
                break;
            }
            if let Some(depth) = depth
                && p.bought < p.plan.lots
                && at > p.row.stop_at
                && at >= self.last + f64::from(a.delay_secs)
                && p.dir() * (quote - p.pilot_price) <= -depth * p.pilot_price
            {
                if self.try_add(p, at, quote, stage == 1, end)? {
                    if p.open() == 0 {
                        break;
                    }
                    stage += 1;
                    p.log.target_bps = if stage == 1 {
                        p.plan.choices.add_bps
                    } else {
                        p.plan.choices.deep_bps
                    };
                    limit = self.post(p, self.last, p.log.target_bps, false)?;
                    checked = self.tape.funding.through(self.last);
                    i = self.tape.bars.upper(self.last)?;
                    previous = self.tape.bars.known(self.last)?[0];
                    continue;
                }
                stage = 2;
            }
            if let Some(l) = &mut limit
                && self.target(p, l, bar, previous, &mut checked)?
            {
                break;
            }
            previous = at;
            i += 1;
        }
        Ok(())
    }
}

impl Session<'_> {
    fn deferred_exit(&mut self, p: &mut Position<'_>, at: f64, next: f64) -> Result<f64> {
        let Some(rule) = self.d.cfg.protection.defer.as_ref() else {
            return Ok(at);
        };
        let mut expire = (at + f64::from(rule.max_secs)).min(next).min(self.until);
        if at < self.last || expire <= at {
            return Ok(at);
        }
        let [mut previous, price, ..] = self.tape.bars.known(at)?;
        if !p
            .net_position(self, at)
            .defer(&self.d, price, p.row.stop, rule)
        {
            return Ok(at);
        }
        p.log.deferred = true;
        let mut limit = self.post(p, at, rule.target_bps, false)?;
        let mut checked = self.tape.funding.through(at);
        for i in self.tape.bars.upper(at)?..self.tape.bars.len {
            let [t, c, o, opening, ..] = self.tape.bars.row(i)?;
            let bar = [t, c, o, opening];
            let [now, quote, ..] = bar;
            if now >= expire {
                break;
            }
            if p.dir() * (quote - price) < -rule.adverse_bps * 1e-4 * price
                || p.dir() * (quote - p.row.stop) <= 0.
            {
                expire = now;
                break;
            }
            if let Some(l) = &mut limit
                && self.target(p, l, bar, previous, &mut checked)?
            {
                return Ok(now);
            }
            previous = now;
        }
        Ok(expire)
    }

    fn release(&mut self, p: &mut Position<'_>, next: f64) -> Result<()> {
        for event in &p.row.releases {
            if event.at >= self.until || p.open() == 0 {
                break;
            }
            let cumulative = (i128::from(event.cumulative) * i128::from(p.bought)
                / i128::from(p.row.units)) as i64;
            let n = cumulative - p.sold;
            if n == 0 {
                continue;
            }
            let mut at = event.at;
            if n == p.bought {
                at = self.deferred_exit(p, at, next)?;
            }
            if p.open() == 0 || at >= self.until {
                break;
            }
            let send = (at + self.lag()).max(self.last);
            let fill = self.tape.market(
                &self.d,
                send,
                -p.dir(),
                n as f64 * self.d.lot,
                self.cursor,
                self.until,
            )?;
            let Some(fill) = fill else { break };
            if !self.advance(p, fill.at)? {
                break;
            }
            let reason = if n == p.open() {
                Reason::Rule
            } else {
                Reason::Reduction
            };
            self.book(p, at, -n, fill, reason)?;
        }
        if p.open() > 0 {
            self.advance(p, self.until)?;
        }
        Ok(())
    }

    pub fn process(&mut self, row: &Instruction, next: f64, history: &mut History) -> Result<()> {
        let e = &row.entry;
        let side = usize::from(e.side > 0);
        let submit = e.at.max(self.last);
        let before = self.account.cash;
        let cap = self.d.cfg.risk.daily_losses;
        if cap > 0 && history.day == (submit / 86400.) as i64 && history.streak >= cap {
            return self
                .journal
                .signal(e, submit, &self.account, None, Some("日内连续亏损暂停"));
        }
        let age = history.loss_at[side].map_or(1e20, |ts| submit - ts);
        let Some(plan) = self.d.pilot(e, before, age)? else {
            return self.journal.signal(
                e,
                submit,
                &self.account,
                None,
                Some("可用保证金或风险预算不足"),
            );
        };
        let first = plan.first;
        let receipt = self.tape.market(
            &self.d,
            submit + self.lag(),
            f64::from(e.side),
            first as f64 * self.d.lot,
            self.cursor,
            self.until,
        )?;
        let Some(receipt) =
            receipt.filter(|r| row.releases.first().is_none_or(|next| r.at < next.at))
        else {
            return self
                .journal
                .signal(e, submit, &self.account, None, Some("信号结束前未成交"));
        };
        self.journal
            .signal(e, submit, &self.account, Some(&plan), None)?;
        self.account.start();
        let log = Trade {
            id: e.id,
            signal_at: e.at,
            side: e.side,
            submit,
            queued: e.at <= self.last,
            equity_before: before,
            loss_budget: plan.budget,
            plan_lots: plan.lots,
            tags: plan.choices.tags.clone(),
            legs: vec![],
            target_bps: plan.choices.pilot_bps,
            limit: None,
            deferred: false,
            liquidated: false,
        };
        let mut position = Position {
            row,
            plan,
            log,
            pilot_price: 0.,
            bought: 0,
            sold: 0,
            value: 0.,
        };
        self.book(&mut position, submit, first, receipt, Reason::Signal)?;
        self.manage(&mut position)?;
        self.release(&mut position, next)?;
        let mark = self.tape.marks.known(self.last)?[1];
        self.journal.trade(&position.log, &self.account, mark)?;
        if position.open() == 0 {
            let day = (self.last / 86400.) as i64;
            if day != history.day {
                history.day = day;
                history.streak = 0;
            }
            if self.account.cash < before {
                history.streak += 1;
                history.loss_at[side] = Some(self.last);
            } else {
                history.streak = 0;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct History {
    loss_at: [Option<f64>; 2],
    day: i64,
    streak: u32,
}
