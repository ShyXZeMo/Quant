//! One causal decision stream. The learner can publish an admission or one
//! cumulative release, never the rest of a trade. Brokers supply receipts.
//! An increase reserves shared headroom but changes inventory only on receipt.
use super::{
    Decisions,
    balance::{Balance, Execution},
    path::{Basket, History, Reference},
};
use crate::engine::{Action, Order, Reason, Signal, Stats, Step};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
mod paper;
mod portfolio;
pub(crate) use paper::{Paper, Trade};
pub(crate) use portfolio::Portfolio;
pub(super) use portfolio::Room;

#[derive(Clone, Debug)]
pub(crate) enum Edge {
    Admit(Reference),
    Release { id: i64, at: f64, cumulative: i64 },
}

impl Edge {
    pub(crate) fn visible(&self) -> f64 {
        match self {
            Self::Admit(r) => r.stop_at,
            Self::Release { at, .. } => *at,
        }
    }
}

/// "requested" is the decision clock, "visible" is the earliest time all
/// conditions were known, including the first real print on a new interval.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Ticket {
    pub order: Order,
    pub requested: f64,
    pub visible: f64,
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<f64>,
}

/// A broker may return this only for an observable, fully covered intent.
/// Both adapters hand the same contract to the account machine.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Report {
    pub order_id: u64,
    pub at: f64,
    pub value: f64,
    pub fee: f64,
    pub observed: Option<f64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Flow {
    pub balance: Balance,
    pub stats: Stats,
    pub active: Option<Basket>,
    pub pending: Option<Ticket>,
    pub mark: f64,
    pub quote: f64,
    pub last_close: i64,
    pub samples: u64,
    pub sequence: u64,
    pub start: i64,
    pub settled: Option<f64>,
    last_id: Option<i64>,
    pub last_receipt: f64,
    history: History,
    prior: VecDeque<[f64; 2]>,
    next: Option<Reference>,
    releases: VecDeque<(f64, i64)>,
}

impl Flow {
    pub fn new(
        d: &Decisions<'_>,
        start: i64,
        mark: f64,
        history: VecDeque<[f64; 2]>,
    ) -> Result<Self> {
        let sim = &d.cfg.costs.simulation;
        let step = i64::from(d.cfg.context.interval);
        let quote = history.back().context("缺少启动前的采样收盘价")?[1];
        ensure!(
            start > 0
                && start % step == 0
                && mark > 0.
                && mark.is_finite()
                && history
                    .iter()
                    .rev()
                    .enumerate()
                    .all(|(i, [at, c])| *at == (start - i as i64 * step) as f64
                        && c.is_finite()
                        && *c > 0.),
            "启动前行情不连续"
        );
        Ok(Self {
            balance: Balance::new(sim.capital, sim.maintenance_bps * 1e-4 + d.fee, d.lot),
            stats: Stats {
                peak_equity: sim.capital,
                ..Default::default()
            },
            active: None,
            pending: None,
            next: None,
            releases: Default::default(),
            mark,
            quote,
            last_close: start,
            samples: 0,
            sequence: 0,
            start,
            settled: None,
            last_id: None,
            last_receipt: 0.,
            history: History::default(),
            prior: history,
        })
    }
    pub fn resume(&mut self, fresh: &mut Flow) -> Result<()> {
        ensure!(
            self.active.is_none()
                && self.pending.is_none()
                && self.next.is_none()
                && self.releases.is_empty(),
            "逐笔执行中断时仍有持仓或委托，请保留原流水并新建模拟任务"
        );
        ensure!(
            fresh.start >= self.last_close,
            "不能用早于上次收盘的行情恢复"
        );
        self.start = fresh.start;
        self.last_close = fresh.last_close;
        self.prior = std::mem::take(&mut fresh.prior);
        self.mark = fresh.mark;
        self.quote = fresh.quote;
        Ok(())
    }

    pub fn basis(&self, d: &Decisions<'_>) -> f64 {
        self.active
            .as_ref()
            .filter(|a| a.bought > 0)
            .map_or(0., |a| a.net(d, 0., 0.).average)
    }
    pub fn point(&self, d: &Decisions<'_>, at: f64) -> crate::engine::Equity {
        self.balance.point(at, self.mark, self.quote, self.basis(d))
    }
    fn step(&self, d: &Decisions<'_>, at: f64) -> Step {
        Step {
            observed_ms: Some((at * 1000.).round() as i64),
            signal: None,
            orders: Vec::new(),
            cancelled: Vec::new(),
            fills: Vec::new(),
            point: self.point(d, at),
        }
    }
    fn issue(
        &mut self,
        d: &Decisions<'_>,
        at: f64,
        requested: f64,
        change: i64,
        reason: Reason,
        limit: Option<f64>,
    ) -> Result<Step> {
        ensure!(
            self.pending.is_none() && change != 0 && at >= requested,
            "上一条分仓指令尚未确认或信号时间无效"
        );
        let a = self.active.as_ref().context("缺少分仓计划")?;
        self.sequence += 1;
        let mut order = a.order(self.sequence, requested, change, reason);
        // Venue receipts identify a whole second. Keep fractional precision
        // in Ticket.visible and Step.observed_ms. Rounding the order up
        // would reject a valid acknowledgement in that very same second.
        order.visible_at = at.floor() as i64;
        if change > 0 {
            let dist = a.dir() * (self.quote - a.reference.stop) / self.quote * 100.;
            ensure!(
                dist > 0. && dist < 100.,
                "参照止损已越过可执行价格，拒绝增加风险"
            );
            order.stop_pct = Some(dist);
        }
        self.pending = Some(Ticket {
            order: order.clone(),
            requested,
            visible: at,
            limit,
            reserve: d.room.map(|s| s.limit),
            risk: d.room.map(|s| s.entry_risk),
        });
        let mut step = self.step(d, at);
        step.orders.push(order);
        Ok(step)
    }
    fn signal(&self, d: &Decisions<'_>, at: f64, s: Signal) -> Step {
        let mut step = self.step(d, at);
        step.signal = Some(s);
        step
    }
    /// Process one already observed reference update. Events for the model's
    /// warm-up position and events after an earlier net exit cannot reopen it.
    pub fn edge(&mut self, d: &Decisions<'_>, at: f64, edge: Edge) -> Result<Option<Step>> {
        ensure!(
            at.is_finite() && at >= self.last_close as f64,
            "实时信号时钟倒退"
        );
        match edge {
            Edge::Admit(r) => {
                let e = &r.entry;
                e.validate(d.cfg)?;
                ensure!(
                    r.stop_at >= e.at
                        && r.stop_at <= at
                        && r.stop.is_finite()
                        && r.stop > 0.
                        && r.units > 0,
                    "参照开仓价格、时间或数量无效"
                );
                if e.at < self.start as f64 || self.last_id.is_some_and(|id| e.id <= id) {
                    return Ok(None);
                }
                self.last_id = Some(e.id);
                if d.entry_blocked(e) {
                    return Ok(Some(self.signal(
                        d,
                        at,
                        e.signal(
                            at,
                            self.balance.cash,
                            None,
                            Some("行情恢复或信号过期，跳过入场"),
                        ),
                    )));
                }
                ensure!(self.next.is_none(), "上一笔排队信号未决");
                if let Some(a) = &self.active {
                    ensure!(a.releasing, "持仓参照重叠");
                    self.next = Some(r);
                    if a.wait.is_some() && self.pending.is_none() {
                        return self.finish_wait(d, at).map(Some);
                    }
                    return Ok(None);
                }
                self.admit(d, at, r).map(Some)
            }
            Edge::Release {
                id,
                at: requested,
                cumulative,
            } => {
                ensure!(
                    requested <= at && requested.is_finite(),
                    "收到尚未生效的参照退出"
                );
                if self.next.as_ref().is_some_and(|r| r.entry.id == id) {
                    let e = self.next.take().unwrap().entry;
                    return Ok(Some(self.signal(
                        d,
                        at,
                        e.signal(at, self.balance.cash, None, Some("排队期间参照信号已结束")),
                    )));
                }
                let Some(a) = self.active.as_ref().filter(|a| a.reference.entry.id == id) else {
                    return Ok(None);
                };
                ensure!(
                    cumulative > 0
                        && cumulative <= a.reference.units
                        && requested >= a.reference.entry.at,
                    "参照减仓越界"
                );
                let mut cancelled = None;
                if let Some(t) = &self.pending
                    && t.order.action.increase()
                {
                    // Only an unfilled paper order can be interrupted. The
                    // connected broker finishes or reconciles before advancing.
                    cancelled = Some(t.order.id);
                    self.pending = None;
                    if a.bought == 0 {
                        let mut step = self.signal(
                            d,
                            at,
                            a.reference.entry.signal(
                                at,
                                self.balance.cash,
                                None,
                                Some("信号结束前未成交"),
                            ),
                        );
                        step.cancelled.push(cancelled.unwrap());
                        self.active = None;
                        return Ok(Some(step));
                    }
                }
                self.releases.push_back((requested, cumulative));
                let mut result = self.drain(d, at)?;
                if let Some(id) = cancelled {
                    result
                        .get_or_insert_with(|| self.step(d, at))
                        .cancelled
                        .push(id);
                }
                Ok(result)
            }
        }
    }

    fn admit(&mut self, d: &Decisions<'_>, at: f64, r: Reference) -> Result<Step> {
        let before = self.balance.cash;
        if d.entry_blocked(&r.entry) {
            return Ok(self.signal(
                d,
                at,
                r.entry
                    .signal(at, before, None, Some("排队信号已过期，跳过入场")),
            ));
        }
        let equity = d.room.map_or(before, |s| s.equity);
        let submit = r.entry.at.max(self.last_receipt);
        let plan = match self.history.plan(d, &r.entry, submit, equity)? {
            Ok(p) => p,
            Err(reason) => {
                return Ok(self.signal(d, at, r.entry.signal(at, equity, None, Some(reason))));
            }
        };
        let signal = r.entry.signal(at, equity, Some(&plan), None);
        self.balance.start();
        let size = plan.first;
        self.active = Some(Basket::new(r, plan, before));
        let mut step = self.issue(d, at, submit, size, Reason::Signal, None)?;
        step.signal = Some(signal);
        Ok(step)
    }

    pub fn drain(&mut self, d: &Decisions<'_>, at: f64) -> Result<Option<Step>> {
        if self.pending.is_some() {
            return Ok(None);
        }
        while let Some((requested, total)) = self.releases.pop_front() {
            let Some(a) = &mut self.active else { continue };
            let n = a.reduction(d, total)?;
            if n == 0 {
                continue;
            }
            if n == a.bought
                && requested >= self.last_receipt
                && self.next.is_none()
                && a.defer(d, a.net(d, self.balance.funds, 0.), requested, self.quote)?
            {
                return Ok(None);
            }
            let reason = a.exit_reason(n);
            return self.issue(d, at, requested, -n, reason, None).map(Some);
        }
        if self.active.is_none()
            && let Some(next) = self.next.take()
        {
            return self.admit(d, at, next).map(Some);
        }
        Ok(None)
    }
    fn finish_wait(&mut self, d: &Decisions<'_>, at: f64) -> Result<Step> {
        let a = self.active.as_mut().context("延后退出缺少持仓")?;
        // A new entry ends the grace period at its decision timestamp.
        // The first confirming print may arrive later. Keep both clocks so
        // neither broker can trade before the interruption was observed.
        let expiry = a.wait.take().context("延后退出缺少截止时间")?.expires;
        let requested = self.next.as_ref().map_or(at, |r| r.entry.at).min(expiry);
        a.limit = None;
        let n = a.open();
        self.issue(d, at, requested, -n, Reason::Rule, None)
    }
    pub fn timeout(&mut self, d: &Decisions<'_>, at: f64) -> Result<Option<Step>> {
        if self.pending.is_none()
            && self
                .active
                .as_ref()
                .and_then(|a| a.wait)
                .is_some_and(|w| at >= w.expires)
        {
            return self.finish_wait(d, at).map(Some);
        }
        Ok(None)
    }
}

impl Flow {
    pub fn marked(&mut self, d: &Decisions<'_>, at: f64, mark: f64) -> Result<Option<Step>> {
        ensure!(
            mark.is_finite() && mark > 0. && at >= self.last_close as f64,
            "标记价格或时间无效"
        );
        self.mark = mark;
        let healthy = self.balance.check(at, mark, self.basis(d));
        self.update_stats();
        if d.room.map_or(!healthy, |s| !s.healthy) {
            // A liquidation ends this session. Never drain a queued signal
            // or leave the opposite leg's unfilled increase live.
            self.next = None;
            self.releases.clear();
            if self
                .pending
                .as_ref()
                .is_some_and(|t| t.order.reason == Reason::Maintenance)
            {
                return Ok(None);
            }
            let cancelled = self.pending.take();
            if self.balance.lots == 0 {
                self.active = None;
                return Ok(cancelled.map(|t| {
                    let mut s = self.step(d, at);
                    s.cancelled.push(t.order.id);
                    s
                }));
            }
            let mut step = self.issue(
                d,
                at,
                at,
                -self.balance.lots.abs(),
                Reason::Maintenance,
                None,
            )?;
            step.cancelled.extend(cancelled.map(|v| v.order.id));
            return Ok(Some(step));
        }
        Ok(None)
    }
    /// Funding precedes the mark at the same timestamp. Reference reductions
    /// precede new risk, including when a release rounds down to zero lots.
    #[cfg(test)]
    pub fn close(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        funding: Option<f64>,
        edges: Vec<Edge>,
    ) -> Result<Vec<Step>> {
        ensure!(
            bar[0] == self.last_close as f64 + f64::from(d.cfg.context.interval),
            "实时行情没有连续收盘"
        );
        self.sample(d, bar, mark, funding.map(|v| (bar[0], v)), edges)
    }
    /// Verified archives can have empty intervals. A passive order will
    /// still require two consecutive observations before crossing.
    pub(crate) fn sample(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        funding: Option<(f64, f64)>,
        edges: Vec<Edge>,
    ) -> Result<Vec<Step>> {
        let prev = self.last_close as f64;
        self.observe(d, bar, mark, funding)?;
        let at = bar[0];
        let mut steps = Vec::new();
        if let Some(step) = self.marked(d, at, mark)? {
            return Ok(vec![step]);
        }
        for edge in edges {
            ensure!(edge.visible() <= at, "参照信号晚于可见采样");
            steps.extend(self.edge(d, at, edge)?);
        }
        self.evaluate(d, bar, mark, funding.map(|v| v.0), Some(prev), &mut steps)?;
        if steps.is_empty() {
            steps.push(self.step(d, at));
        }
        Ok(steps)
    }
    fn observe(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        funding: Option<(f64, f64)>,
    ) -> Result<()> {
        let [at, quote, first, open] = bar;
        let prev = self.last_close as f64;
        ensure!(
            at >= prev + f64::from(d.cfg.context.interval)
                && first >= prev
                && first < at
                && [quote, mark, open].iter().all(|p| p.is_finite() && *p > 0.),
            "实时采样或标记价格缺失，暂停推进"
        );
        self.last_close = at as i64;
        self.samples += 1;
        self.quote = quote;
        self.mark = mark;
        self.prior.push_back([at, quote]);
        let back = at - f64::from(d.cfg.allocation.lookback_secs);
        while self.prior.get(1).is_some_and(|v| v[0] <= back) {
            self.prior.pop_front();
        }
        if let Some((settled, delta)) = funding {
            ensure!(settled > prev && settled <= at, "实时资金费时间无效");
            self.pay(settled, delta)?;
        }
        Ok(())
    }
    // Only a confirmed no-trade interval can advance the clock without
    // changing the last executable quote or the price history.
    pub(crate) fn advance_idle(
        &mut self,
        d: &Decisions<'_>,
        end: f64,
        funding: Option<f64>,
    ) -> Result<()> {
        ensure!(
            end == self.last_close as f64 + f64::from(d.cfg.context.interval),
            "空采样时间不连续"
        );
        if let Some(delta) = funding {
            self.pay(end, delta)?;
        }
        self.last_close = end as i64;
        self.samples += 1;
        Ok(())
    }

    fn pay(&mut self, settled: f64, delta: f64) -> Result<()> {
        ensure!(
            delta.is_finite() && self.settled.is_none_or(|t| t < settled),
            "资金费重复或无效"
        );
        let cost = self.balance.qty() * delta;
        self.balance.cash -= cost;
        self.balance.funds += cost;
        self.stats.funding += cost;
        self.settled = Some(settled);
        Ok(())
    }
    fn evaluate(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        settled: Option<f64>,
        prev: Option<f64>,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        let [at, quote, ..] = bar;
        if self.pending.is_none()
            && let Some(a) = &mut self.active
            && at > a.last_fill
        {
            let net = a.net(d, self.balance.funds, 0.);
            if a.expired(d, at, quote) {
                steps.push(self.finish_wait(d, at)?);
            } else if !d.risk_only
                && let Some(size) = a
                    .addition(d, at, quote, mark, net, |t| {
                        self.prior
                            .iter()
                            .rev()
                            .find(|v| v[0] <= t)
                            .map(|v| v[1])
                            .context("回踩条件缺少历史收盘价")
                    })?
                    .filter(|size| *size > 0)
            {
                steps.push(self.issue(d, at, at, size, Reason::Pullback, None)?);
            } else if !d.risk_only
                && let Some(limit) = a.target(d, net, bar, prev, settled)?
            {
                let n = a.open();
                steps.push(self.issue(
                    d,
                    at,
                    limit.posted,
                    -n,
                    Reason::NetTarget,
                    Some(limit.level),
                )?);
            }
        }
        Ok(())
    }
    fn update_stats(&mut self) {
        self.balance.extrema.clear();
        self.stats.max_drawdown_pct = self.balance.drawdown;
        self.stats.peak_equity = self.balance.peak;
    }
    /// Aggregate only the current order. The dispatcher has already verified
    /// exchange identity, side, contract and protective orders. A partial or
    /// absent receipt must go to reconciliation, not into a paper fill.
    pub fn exchange_report(
        &self,
        d: &Decisions<'_>,
        receipts: &[crate::engine::Receipt],
        observed: f64,
    ) -> Result<Report> {
        let t = self.pending.as_ref().context("没有待确认的分仓委托")?;
        ensure!(
            t.order.reason != Reason::Maintenance,
            "保证金风险请核对交易所持仓"
        );
        ensure!(
            observed.is_finite() && observed >= t.visible,
            "交易所回执早于信号可见时间"
        );
        let mut value = 0.;
        let mut fee = 0.;
        let mut lots = 0i64;
        let mut at = t.visible;
        let sign = if t.order.buy() { 1. } else { -1. };
        for r in receipts {
            ensure!(
                r.order_id == t.order.id
                    && r.lots > 0
                    && r.price.is_finite()
                    && r.price > 0.
                    && r.fee.is_finite()
                    && r.at >= t.visible.floor() as i64
                    && r.visible_at >= r.at
                    && r.visible_at <= observed.ceil() as i64
                    && t.limit
                        .is_none_or(|p| sign * (r.price - p) <= d.cfg.context.tick_size * 1e-6),
                "交易所回执与当前委托或保护限价不符"
            );
            lots = lots.checked_add(r.lots).context("成交数量越界")?;
            value += r.price * r.lots as f64 * d.lot;
            fee += r.fee;
            at = at.max(r.at as f64);
        }
        ensure!(lots == t.order.remaining(), "交易所未完整成交，请对账");
        Ok(Report {
            order_id: t.order.id,
            at,
            value,
            fee,
            observed: Some(observed),
        })
    }
    fn confirm(&mut self, d: &Decisions<'_>, r: Report) -> Result<Step> {
        ensure!(
            self.pending
                .as_ref()
                .is_some_and(|t| t.order.id == r.order_id),
            "成交与当前委托不匹配"
        );
        let mut step = self.receipt(d, r.at, r.value, r.fee)?;
        if let Some(observed) = r.observed {
            step.observed_ms = Some((observed * 1000.).round() as i64);
            step.fills[0].visible_at = observed.ceil() as i64;
        }
        Ok(step)
    }
    #[cfg(test)]
    pub fn external(
        &mut self,
        d: &Decisions<'_>,
        receipts: &[crate::engine::Receipt],
        observed: f64,
    ) -> Result<Step> {
        self.confirm(d, self.exchange_report(d, receipts, observed)?)
    }
    #[cfg(test)]
    pub(crate) fn simulated(&mut self, d: &Decisions<'_>, at: f64, value: f64) -> Result<Step> {
        self.receipt(d, at, value, d.fee * value)
    }
    fn receipt(&mut self, d: &Decisions<'_>, at: f64, value: f64, fee: f64) -> Result<Step> {
        let ticket = self.pending.as_ref().context("没有待确认的分仓委托")?;
        ensure!(
            at.is_finite() && at >= ticket.visible && at >= self.last_receipt,
            "分仓成交时间早于信号或上一笔成交"
        );
        let o = &ticket.order;
        let change = if o.action.increase() {
            o.remaining()
        } else {
            -o.remaining()
        };
        let a = self.active.as_mut().context("缺失分仓计划")?;
        let (fill, point, healthy) = self.balance.apply(
            d,
            a,
            o,
            Execution {
                at,
                mark: self.mark,
                value,
                fee,
                change,
            },
        )?;
        self.last_receipt = at;
        self.stats.fills += 1;
        self.stats.fees += fee;
        self.stats.realized += fill.realized;
        if let Some(net) = fill.trade_net {
            self.history
                .settle(a.reference.entry.side, at, a.equity, self.balance.cash);
            self.stats.completed += 1;
            self.stats.wins += u64::from(net > 0.);
            self.stats.losses += u64::from(net < 0.);
            self.stats.maintenance_calls += u64::from(o.reason == Reason::Maintenance);
            self.active = None;
            self.releases.clear();
        } else if change > 0 {
            a.post(
                d,
                a.net(d, self.balance.funds, 0.),
                at,
                o.action == Action::Open,
            )?;
        }
        self.pending = None;
        self.update_stats();
        ensure!(
            healthy || self.active.is_none() || d.room.is_some(),
            "成交后保证金不足，停止增加风险并核对持仓"
        );
        Ok(Step {
            observed_ms: Some((at * 1000.).round() as i64),
            signal: None,
            orders: vec![],
            cancelled: vec![],
            fills: vec![fill],
            point,
        })
    }
}

#[cfg(test)]
mod tests;
