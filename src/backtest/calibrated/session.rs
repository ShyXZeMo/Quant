use super::{
    account::Balance,
    broker::Fill as Receipt,
    input::{Instruction, Tape},
    journal::{Journal, Leg, Limit, Trade},
};
use crate::engine::{
    Reason,
    layered::{
        Decisions, NetPosition,
        balance::Execution,
        path::{Basket, History, Reference},
    },
};
use anyhow::Result;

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
struct Position {
    path: Basket,
    log: Trade,
}
impl Position {
    fn net_position(&self, s: &Session<'_>, at: f64) -> NetPosition {
        self.path
            .net(&s.d, s.account.funds, s.tape.funding.delta(s.last, at))
    }
}
impl Session<'_> {
    fn lag(&self) -> f64 {
        f64::from(self.d.cfg.costs.simulation.latency_secs)
    }

    fn book(
        &mut self,
        p: &mut Position,
        requested: f64,
        change: i64,
        receipt: Receipt,
        reason: Reason,
    ) -> Result<()> {
        let order = p
            .path
            .order(self.journal.sequence + 1, requested, change, reason);
        let fee = if reason == Reason::Maintenance {
            p.log.liquidated = true;
            0.
        } else {
            receipt.value * self.d.fee
        };
        let mark = self.tape.marks.known(receipt.at)?[1];
        let (fill, point, healthy) = self.account.apply(
            &self.d,
            &mut p.path,
            &order,
            Execution {
                at: receipt.at,
                mark,
                value: receipt.value,
                fee,
                change,
            },
        )?;
        self.cursor = receipt.next;
        self.last = receipt.at;
        self.basis = p.path.net(&self.d, 0., 0.).average;
        self.journal.flush_extrema(&mut self.account)?;
        self.journal.record(point, order, fill)?;
        p.log.legs.push(Leg {
            requested,
            at: receipt.at,
            change,
            value: receipt.value,
            fallback: receipt.fallback,
            reason,
        });
        if !healthy && p.path.open() > 0 {
            self.liquidate(p, receipt.at, mark)?;
        }
        Ok(())
    }
    fn liquidate(&mut self, p: &mut Position, at: f64, mark: f64) -> Result<()> {
        let value = p.path.open() as f64 * self.d.lot * mark;
        self.book(
            p,
            at,
            -p.path.open(),
            Receipt {
                at,
                value,
                next: self.cursor,
                fallback: false,
            },
            Reason::Maintenance,
        )
    }

    fn advance(&mut self, p: &mut Position, at: f64) -> Result<bool> {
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

    fn target(
        &mut self,
        p: &mut Position,
        bar: [f64; 4],
        prev: f64,
        checked: &mut usize,
    ) -> Result<bool> {
        let at = bar[0];
        let funding = &self.tape.funding;
        let n = funding.through(at);
        let settled = (n > *checked).then(|| funding.0[n - 1][0]);
        *checked = n;
        let net = p.net_position(self, at);
        let Some(limit) = p.path.target(&self.d, net, bar, Some(prev), settled)? else {
            return Ok(false);
        };
        if self.advance(p, at)? {
            p.log.limit = Some(Limit {
                posted: limit.posted,
                at,
                price: limit.level,
                observed: bar[1],
            });
            let value = p.path.open() as f64 * self.d.lot * limit.level;
            self.book(
                p,
                limit.posted,
                -p.path.open(),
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
    fn try_add(&mut self, p: &mut Position, at: f64, size: i64, deadline: f64) -> Result<bool> {
        if size == 0 || at + self.lag() >= deadline {
            return Ok(false);
        }
        let fill = self.tape.market(
            &self.d,
            at + self.lag(),
            p.path.dir(),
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
    fn manage(&mut self, p: &mut Position, end: f64) -> Result<()> {
        let net = p.net_position(self, self.last);
        p.path.post(&self.d, net, self.last, true)?;
        let mut checked = self.tape.funding.through(self.last);
        let mut i = self.tape.bars.upper(self.last)?;
        let mut previous = self.tape.bars.known(self.last)?[0];
        while i < self.tape.bars.len && p.path.open() > 0 {
            let [t, c, o, opening, ..] = self.tape.bars.row(i)?;
            let bar = [t, c, o, opening];
            let [at, quote, ..] = bar;
            if at >= end {
                break;
            }
            if !p.path.tracking(&self.d) {
                break;
            }
            let net = p.net_position(self, at);
            let mark = self.tape.marks.known(at)?[1];
            if let Some(size) = p.path.addition(&self.d, at, quote, mark, net, |t| {
                Ok(self.tape.bars.known(t)?[1])
            })? {
                p.log.tags = p.path.plan.choices.tags.clone();
                if self.try_add(p, at, size, end)? {
                    if p.path.open() == 0 {
                        break;
                    }
                    p.log.target_bps = p.path.nominal;
                    let held = p.net_position(self, self.last);
                    p.path.post(&self.d, held, self.last, false)?;
                    checked = self.tape.funding.through(self.last);
                    i = self.tape.bars.upper(self.last)?;
                    previous = self.tape.bars.known(self.last)?[0];
                    continue;
                }
                p.path.stage = 2;
            }
            if p.path.limit.is_some() && self.target(p, bar, previous, &mut checked)? {
                break;
            }
            previous = at;
            i += 1;
        }
        Ok(())
    }
}

impl Session<'_> {
    fn deferred_exit(&mut self, p: &mut Position, at: f64, next: f64) -> Result<f64> {
        let Some(rule) = self.d.cfg.protection.defer.as_ref() else {
            return Ok(at);
        };
        let mut expire = (at + f64::from(rule.max_secs)).min(next).min(self.until);
        if at < self.last || expire <= at {
            return Ok(at);
        }
        let [mut previous, price, ..] = self.tape.bars.known(at)?;
        let held = p.net_position(self, at);
        if !p.path.defer(&self.d, held, at, price)? {
            return Ok(at);
        }
        p.log.deferred = true;
        let mut checked = self.tape.funding.through(at);
        for i in self.tape.bars.upper(at)?..self.tape.bars.len {
            let [t, c, o, opening, ..] = self.tape.bars.row(i)?;
            let bar = [t, c, o, opening];
            let [now, quote, ..] = bar;
            if now >= expire {
                break;
            }
            if p.path.expired(&self.d, now, quote) {
                expire = now;
                break;
            }
            if p.path.limit.is_some() && self.target(p, bar, previous, &mut checked)? {
                return Ok(now);
            }
            previous = now;
        }
        Ok(expire)
    }

    fn release(&mut self, p: &mut Position, row: &Instruction, next: f64) -> Result<()> {
        for event in &row.releases {
            if event.at >= self.until || p.path.open() == 0 {
                break;
            }
            let n = p.path.reduction(&self.d, event.cumulative)?;
            if n == 0 {
                continue;
            }
            let mut at = event.at;
            if n == p.path.bought {
                at = self.deferred_exit(p, at, next)?;
            }
            if p.path.open() == 0 || at >= self.until {
                break;
            }
            let send = (at + self.lag()).max(self.last);
            let fill = self.tape.market(
                &self.d,
                send,
                -p.path.dir(),
                n as f64 * self.d.lot,
                self.cursor,
                self.until,
            )?;
            let Some(fill) = fill else { break };
            if !self.advance(p, fill.at)? {
                break;
            }
            let reason = p.path.exit_reason(n);
            self.book(p, at, -n, fill, reason)?;
        }
        if p.path.open() > 0 {
            self.advance(p, self.until)?;
        }
        Ok(())
    }

    pub fn process(&mut self, row: &Instruction, next: f64, history: &mut History) -> Result<()> {
        let e = &row.entry;
        let submit = e.at.max(self.last);
        let before = self.account.cash;
        let plan = match history.plan(&self.d, e, submit, before)? {
            Ok(plan) => plan,
            Err(reason) => {
                return self
                    .journal
                    .signal(e, submit, &self.account, None, Some(reason));
            }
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
        let reference = Reference {
            entry: e.clone(),
            stop: row.stop,
            stop_at: row.stop_at,
            units: row.units,
        };
        let mut position = Position {
            path: Basket::new(reference, plan, before),
            log,
        };
        self.book(&mut position, submit, first, receipt, Reason::Signal)?;
        let end = row
            .releases
            .first()
            .map_or(self.until, |r| r.at.min(self.until));
        self.manage(&mut position, end)?;
        self.release(&mut position, row, next)?;
        let mark = self.tape.marks.known(self.last)?[1];
        self.journal.trade(&position.log, &self.account, mark)?;
        if position.path.open() == 0 {
            history.settle(e.side, self.last, before, self.account.cash);
        }
        Ok(())
    }
}
