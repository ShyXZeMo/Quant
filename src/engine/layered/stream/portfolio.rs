//! One account, independent reference lifetimes. A leg records its own
//! P&L relative to the opening capital. Only account equity and gross
//! (never net) reservations can authorize another increase.
use super::{Decisions, Edge, Flow, Reference, Step, Ticket};
use crate::engine::{Equity, Stats};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub(in crate::engine::layered) struct Room {
    pub equity: f64,
    pub healthy: bool,
    /// Only the last position can exhaust the pooled deposit.
    pub liquidation_cash: Option<f64>,
    pub budget: f64,
    pub occupied: f64,
    pub margin: f64,
    pub risk: f64,
    pub entry_risk: f64,
    pub price: f64,
    pub limit: f64,
}

#[derive(Default, Clone, Copy)]
struct Reserved {
    cost: f64,
    gross: f64,
    loss: f64,
}
impl Flow {
    fn reserved(&self, d: &Decisions<'_>) -> Reserved {
        let Some(a) = &self.active else {
            return Reserved::default();
        };
        let held = a.open() as f64 * d.lot;
        let basis = self.basis(d);
        let exit = d.execution_price(a.reference.stop, -a.dir());
        let loss = |price: f64| {
            (a.dir() * (price - exit) + d.fee * (price + exit) + price * d.cfg.risk.add_buffer)
                .max(0.)
        };
        let mut r = Reserved {
            cost: held * basis,
            gross: held * basis.max(self.mark),
            loss: held * loss(basis) + self.balance.funds.max(0.),
        };
        // Nothing is released by an unconfirmed reduction, including a
        // resting net exit. Mark and cost are both non-nettable.
        if let Some(t) = &self.pending
            && t.order.action.increase()
        {
            let qty = t.order.remaining() as f64 * d.lot;
            let price = t.reserve.unwrap_or(self.quote);
            r.cost += qty * price;
            r.gross += qty * price.max(self.mark);
            r.loss += qty * t.risk.unwrap_or_else(|| loss(price));
        }
        r
    }
    fn knows(&self, id: i64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.reference.entry.id == id)
            || self.next.as_ref().is_some_and(|r| r.entry.id == id)
    }
}

/// The flattened primary image remains readable for older flat paper sessions.
/// There is no second opening deposit in the account or in any journal event.
#[derive(Serialize, Deserialize)]
pub(crate) struct Portfolio {
    #[serde(flatten)]
    pub primary: Flow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short: Option<Box<Flow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extrema: Option<[f64; 2]>,
}
impl Portfolio {
    pub fn new(d: &Decisions<'_>, primary: Flow) -> Result<Self> {
        let (short, extrema) = if d.cfg.hedge {
            let other = Flow::new(d, primary.start, primary.mark, primary.prior.clone())?;
            (
                Some(Box::new(other)),
                Some([d.cfg.costs.simulation.capital, 0.]),
            )
        } else {
            (None, None)
        };
        Ok(Self {
            primary,
            short,
            extrema,
        })
    }
    pub fn archived(
        d: &Decisions<'_>,
        start: i64,
        mark: f64,
        history: std::collections::VecDeque<[f64; 2]>,
    ) -> Result<Self> {
        let mut p = Self::new(d, Flow::new(d, start, mark, [[start as f64, mark]].into())?)?;
        for f in p.legs_mut() {
            f.quote = history.back().map_or(mark, |r| r[1]);
            f.prior = history.clone();
        }
        Ok(p)
    }
    pub fn fund(&mut self, at: f64, delta: f64) -> Result<()> {
        for f in self.legs_mut() {
            f.pay(at, delta)?;
        }
        Ok(())
    }

    /// Only the basket present at the settlement boundary owns the carry.
    /// A later basket was opened against the old cash balance, so move its
    /// reference equity with the cash adjustment and leave its P&L intact.
    pub(crate) fn credit_funding(
        &mut self,
        d: Option<&Decisions<'_>>,
        leg: usize,
        reference: i64,
        cost: f64,
        visible: i64,
    ) -> Result<()> {
        let f = self
            .legs_mut()
            .nth(leg)
            .context("资金费持仓方向与账户不一致")?;
        f.balance.cash -= cost;
        f.stats.funding += cost;
        ensure!(
            f.balance.cash.is_finite() && f.stats.funding.is_finite(),
            "资金费入账金额越界"
        );
        if let Some(a) = &mut f.active {
            if a.reference.entry.id == reference && a.bought > 0 {
                f.balance.funds += cost;
                // Closed sessions have no decision clock. Adjust the ledger
                // without changing their final exit instructions or targets.
                if let Some(d) = d {
                    let held = a.net(d, f.balance.funds, 0.);
                    if let Some(limit) = &mut a.limit {
                        limit.refresh(d, held, visible as f64, Some(visible as f64))?;
                    }
                }
            } else {
                a.equity -= cost;
            }
        }
        Ok(())
    }

    /// Some exchanges return only a net contract debit across both sides.
    /// Preserve cash without inventing a per-side take-profit adjustment.
    pub(crate) fn shared_funding(&mut self, cost: f64) -> Result<()> {
        let f = &mut self.primary;
        f.balance.cash -= cost;
        f.stats.funding += cost;
        if let Some(b) = &mut f.active {
            b.equity -= cost;
        }
        ensure!(
            f.balance.cash.is_finite() && f.stats.funding.is_finite(),
            "资金费入账金额越界"
        );
        Ok(())
    }
    pub fn resume(&mut self, fresh: &mut Self) -> Result<()> {
        ensure!(
            self.short.is_some() == fresh.short.is_some(),
            "不能以不同的持仓模式恢复任务"
        );
        if let (Some(a), Some(b)) = (&mut self.short, &mut fresh.short) {
            a.resume(b)?;
        }
        self.primary.resume(&mut fresh.primary)
    }
    pub fn legs(&self) -> impl Iterator<Item = &Flow> {
        std::iter::once(&self.primary).chain(self.short.as_deref())
    }
    fn legs_mut(&mut self) -> impl Iterator<Item = &mut Flow> {
        std::iter::once(&mut self.primary).chain(self.short.as_deref_mut())
    }
    pub fn leg(&self, i: usize) -> &Flow {
        if i == 0 {
            &self.primary
        } else {
            self.short.as_deref().expect("hedged leg")
        }
    }
    pub fn forget_queued(&mut self) -> u64 {
        self.legs_mut()
            .map(|f| u64::from(f.next.take().is_some()))
            .sum()
    }

    /// Cancel only an unsubmitted increase. Never discard an existing
    /// basket, its releases, a confirmed fill or a risk-reducing intent.
    pub fn skip_unsent(&mut self, d: &Decisions<'_>, id: u64) -> Result<Step> {
        let leg = self
            .legs_mut()
            .find(|f| f.pending.as_ref().is_some_and(|t| t.order.id == id))
            .context("缺少待跳过的分仓意图")?;
        let t = leg.pending.as_ref().unwrap();
        ensure!(
            t.order.action.increase() && t.order.filled == 0,
            "不能跳过已成交或减仓委托"
        );
        let at = t.visible;
        leg.pending = None;
        if leg.active.as_ref().is_some_and(|a| a.bought == 0) {
            leg.active = None;
        }
        let mut step = leg.step(d, at);
        step.cancelled.push(id);
        self.summarize(d, &mut step);
        Ok(step)
    }

    pub fn positions(&self) -> [i64; 2] {
        let n = self.primary.balance.lots;
        [
            n.max(0),
            self.short.as_ref().map_or((-n).max(0), |b| -b.balance.lots),
        ]
    }
    pub fn pending(&self) -> Vec<(usize, &Ticket)> {
        let mut orders: Vec<_> = self
            .legs()
            .enumerate()
            .filter_map(|(i, f)| Some((i, f.pending.as_ref()?)))
            .collect();
        orders.sort_unstable_by_key(|(_, t)| t.order.id);
        orders
    }
    pub fn quote(&mut self, price: f64) {
        for f in self.legs_mut() {
            f.quote = price;
        }
    }
    pub fn point(&self, d: &Decisions<'_>, at: f64) -> Equity {
        let mut p = self.primary.point(d, at);
        if let Some(other) = &self.short {
            let q = other.point(d, at);
            let initial = d.cfg.costs.simulation.capital;
            p.cash += q.cash - initial;
            p.equity += q.equity - initial;
            p.short_lots = q.short_lots;
            p.drawdown_pct = 100. * (1. - p.equity / self.extrema.unwrap()[0]).max(0.);
        }
        p
    }
    pub fn stats(&self) -> Stats {
        let mut a = self.primary.stats.clone();
        if let Some(other) = &self.short {
            let b = &other.stats;
            a.fills += b.fills;
            a.completed += b.completed;
            a.wins += b.wins;
            a.losses += b.losses;
            a.fees += b.fees;
            a.funding += b.funding;
            a.realized += b.realized;
            a.maintenance_calls += b.maintenance_calls;
            [a.peak_equity, a.max_drawdown_pct] = self.extrema.unwrap();
        }
        a
    }
    pub fn exposure(&self, d: &Decisions<'_>) -> (f64, f64) {
        self.legs().fold((0., 0.), |(cost, loss), f| {
            let r = f.reserved(d);
            (cost + r.cost, loss + r.loss)
        })
    }
    fn revalue(&mut self, d: &Decisions<'_>, at: f64) {
        if let Some([peak, dd]) = self.extrema {
            let p = self.point(d, at);
            self.extrema = Some([peak.max(p.equity), dd.max(p.drawdown_pct)]);
        }
    }
    fn summarize(&self, d: &Decisions<'_>, s: &mut Step) {
        if self.short.is_none() {
            return;
        }
        let mut p = self.point(d, s.point.ts as f64);
        p.visible_at = s.point.visible_at;
        p.close = s.point.close;
        for f in &mut s.fills {
            f.cash = p.cash;
        }
        s.point = p;
    }
    fn scoped<'a>(&self, d: &Decisions<'a>, i: usize, entry: Option<&Reference>) -> Decisions<'a> {
        let mut local = d.clone();
        if self.short.is_none() {
            return local;
        }
        let this = self.leg(i);
        let peer = self.leg(1 - i).reserved(d);
        let equity = self.point(d, this.last_close as f64).equity;
        let gross = self
            .legs()
            .map(|f| f.balance.qty().abs() * f.mark)
            .sum::<f64>();
        let healthy = equity > gross * (d.cfg.costs.simulation.maintenance_bps * 1e-4 + d.fee);
        let a = &d.cfg.allocation;
        let budget = a.budget.min(equity.max(0.) * a.risk_pct * 0.01);
        let price = this.quote.max(this.mark);
        let price = entry.map_or(price, |r| price.max(r.entry.mark).max(r.entry.quote));
        let limit = d.execution_price(price * (1. + d.cfg.risk.price_pad), 1.);
        let reference = entry
            .or(this.next.as_ref())
            .or_else(|| this.active.as_ref().map(|a| &a.reference));
        let entry_risk = reference.map_or(0., |r| {
            let dir = f64::from(r.entry.side);
            let exit = d.execution_price(r.stop, -dir);
            let worst = if dir > 0. {
                limit
            } else {
                d.execution_price(this.quote.min(this.mark) * (1. - d.cfg.risk.price_pad), -1.)
            };
            let pad = if this.active.is_none() {
                d.cfg.risk.pilot_buffer
            } else {
                d.cfg.risk.add_buffer
            };
            (dir * (worst - exit) + d.fee * (limit + exit) + limit * pad)
                .max(d.cfg.risk.min_loss_per_unit)
        });
        local.room = Some(Room {
            equity,
            healthy,
            liquidation_cash: (self.leg(1 - i).balance.lots == 0)
                .then(|| d.cfg.costs.simulation.capital - self.leg(1 - i).balance.cash),
            budget,
            occupied: peer.gross,
            margin: peer.gross * (d.margin + d.fee * (2. + d.margin)),
            risk: peer.loss,
            entry_risk,
            price,
            limit,
        });
        local
    }
    /// Sequence and settled-loss history are account-wide. Run one event
    /// to completion before computing headroom for the next event.
    fn apply<T>(&mut self, i: usize, op: impl FnOnce(&mut Flow) -> Result<T>) -> Result<T> {
        if i == 0 {
            return op(&mut self.primary);
        }
        let short = self.short.as_mut().context("没有空头持仓通道")?;
        short.sequence = self.primary.sequence;
        short.history = self.primary.history.clone();
        let result = op(short);
        self.primary.sequence = short.sequence;
        self.primary.history = short.history.clone();
        result
    }
    pub fn edge(&mut self, d: &Decisions<'_>, at: f64, event: Edge) -> Result<Option<Step>> {
        if self.short.is_none() {
            return self.primary.edge(d, at, event);
        }
        let (i, entry) = match &event {
            Edge::Admit(r) => {
                let i = r.side().index();
                ensure!(!self.leg(1 - i).knows(r.entry.id), "多空委托引用同一信号");
                (i, Some(r))
            }
            Edge::Release { id, .. } => {
                let Some(i) = self.legs().position(|f| f.knows(*id)) else {
                    return Ok(None);
                };
                (i, None)
            }
        };
        let local = self.scoped(d, i, entry);
        let mut step = self.apply(i, |f| f.edge(&local, at, event))?;
        if let Some(s) = &mut step {
            self.summarize(d, s);
        }
        Ok(step)
    }
    pub fn marked(&mut self, d: &Decisions<'_>, at: f64, price: f64) -> Result<Vec<Step>> {
        if self.short.is_none() {
            return Ok(self.primary.marked(d, at, price)?.into_iter().collect());
        }
        for leg in self.legs_mut() {
            leg.mark = price;
        }
        self.revalue(d, at);
        let mut steps = vec![];
        for i in 0..2 {
            let local = self.scoped(d, i, None);
            if let Some(mut s) = self.apply(i, |f| f.marked(&local, at, price))? {
                self.summarize(d, &mut s);
                steps.push(s);
            }
        }
        Ok(steps)
    }
    pub fn timeout(&mut self, d: &Decisions<'_>, at: f64) -> Result<Vec<Step>> {
        let mut steps = vec![];
        for i in 0..=usize::from(self.short.is_some()) {
            if let Some(mut s) = self.apply(i, |f| f.timeout(d, at))? {
                self.summarize(d, &mut s);
                steps.push(s);
            }
        }
        Ok(steps)
    }
    /// Empty verified windows settle marks and fees only. They can never
    /// cross a passive target or trigger an addition on a stale quote.
    pub fn idle(
        &mut self,
        d: &Decisions<'_>,
        end: f64,
        mark: f64,
        funding: Option<f64>,
        edges: Vec<Edge>,
    ) -> Result<Vec<Step>> {
        for leg in self.legs_mut() {
            leg.advance_idle(d, end, funding)?;
        }
        let mut steps = self.marked(d, end, mark)?;
        if steps.is_empty() {
            for edge in edges {
                steps.extend(self.edge(d, end, edge)?);
            }
        }
        if steps.is_empty() {
            let mut step = self.primary.step(d, end);
            self.summarize(d, &mut step);
            steps.push(step);
        }
        Ok(steps)
    }
    pub fn sample(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        funding: Option<(f64, f64)>,
        edges: Vec<Edge>,
    ) -> Result<Vec<Step>> {
        if self.short.is_none() {
            return self.primary.sample(d, bar, mark, funding, edges);
        }
        let prev = self.primary.last_close as f64;
        let at = bar[0];
        for leg in self.legs_mut() {
            leg.observe(d, bar, mark, funding)?;
        }
        let mut steps = self.marked(d, at, mark)?;
        if !steps.is_empty() {
            return Ok(steps);
        }
        for e in edges {
            ensure!(e.visible() <= at, "参照信号晚于可见采样");
            steps.extend(self.edge(d, at, e)?);
        }
        self.assess(d, bar, mark, Some(prev), &mut steps)?;
        if steps.is_empty() {
            let mut s = self.primary.step(d, at);
            self.summarize(d, &mut s);
            steps.push(s);
        }
        Ok(steps)
    }
    /// Evaluate only executable prices. Does not advance funding, OHLC,
    /// slow lookbacks, close counters or the calibration watermark.
    pub fn intrabar(
        &mut self,
        d: &Decisions<'_>,
        at: f64,
        quote: f64,
        end: i64,
    ) -> Result<Vec<Step>> {
        ensure!(
            at >= self.primary.last_close as f64
                && at >= (end - i64::from(d.cfg.context.interval)) as f64
                && at < end as f64
                && quote.is_finite()
                && quote > 0.,
            "盘中执行价格或时刻无效，当前 {at:.6}，上次收盘 {}，窗口截止 {end}",
            self.primary.last_close
        );
        self.quote(quote);
        let mut steps = vec![];
        if self
            .legs()
            .any(|f| f.active.is_some() && f.pending.is_none())
        {
            self.assess(
                d,
                [at, quote, at, quote],
                self.primary.mark,
                None,
                &mut steps,
            )?;
        }
        Ok(steps)
    }
    fn assess(
        &mut self,
        d: &Decisions<'_>,
        bar: [f64; 4],
        mark: f64,
        previous: Option<f64>,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        let at = bar[0];
        if self.short.is_none() {
            return self.primary.evaluate(d, bar, mark, None, previous, steps);
        }
        // Existing baskets evaluate additions in admission order. For
        // a tie use the original pulse time, independent of direction.
        let mut order = [0, 1];
        order.sort_by_key(|&i| {
            self.leg(i)
                .active
                .as_ref()
                .map(|a| (a.reference.stop_at.to_bits(), a.reference.entry.id))
        });
        for i in order {
            let local = self.scoped(d, i, None);
            let start = steps.len();
            self.apply(i, |f| {
                let settled = previous.and_then(|prev| f.settled.filter(|&t| t > prev && t <= at));
                f.evaluate(&local, bar, mark, settled, previous, steps)
            })?;
            for s in &mut steps[start..] {
                self.summarize(d, s);
            }
        }
        Ok(())
    }
}

impl Portfolio {
    /// One acceptance path for historical, paper and exchange reports.
    /// Source-specific parsing happens before changing account state.
    pub fn accept(&mut self, d: &Decisions<'_>, report: super::Report) -> Result<Vec<Step>> {
        let i = self
            .legs()
            .position(|f| {
                f.pending
                    .as_ref()
                    .is_some_and(|t| t.order.id == report.order_id)
            })
            .context("未找到相应委托或回执已入账")?;
        let local = self.scoped(d, i, None);
        let f = self.leg(i);
        let t = f.pending.as_ref().unwrap();
        if self.short.is_some() && t.order.action.increase() {
            let other = self.leg(1 - i).reserved(d);
            let held = f.balance.qty().abs() * f.basis(d);
            ensure!(
                held + other.cost + report.value <= d.cfg.context.cap + 1e-6,
                "多空成交与在途委托合计超过名义上限，请核对持仓"
            );
        }
        let mut step = self.apply(i, |f| f.confirm(&local, report))?;
        self.revalue(d, report.at);
        self.summarize(d, &mut step);
        let mut out = vec![step];
        let local = self.scoped(d, i, None);
        if let Some(mut s) = self.apply(i, |f| f.drain(&local, report.at))? {
            self.summarize(d, &mut s);
            out.push(s);
        }
        Ok(out)
    }
    /// Only orders already visible before the print may consume it. The
    /// second order sees exactly the volume left by the first one.
    pub fn print(
        &mut self,
        d: &Decisions<'_>,
        paper: &mut super::Paper,
        mut trade: super::Trade,
        through: u64,
    ) -> Result<Vec<Step>> {
        let mut steps = vec![];
        let mut ids = [None, None];
        for (slot, (i, t)) in ids.iter_mut().zip(self.pending()) {
            if t.order.id <= through
                && t.limit.is_none()
                && t.order.reason != super::Reason::Maintenance
            {
                *slot = Some(i);
            }
        }
        for i in ids.into_iter().flatten() {
            if let Some(r) = paper.observe(d, self.leg(i), &mut trade)? {
                steps.extend(self.accept(d, r)?);
            }
        }
        Ok(steps)
    }
}

impl Portfolio {
    /// A venue without subminute candles starts from observed trades.
    /// Before an early pullback request exactly the missing lookback close.
    pub fn missing_close(&self, d: &Decisions<'_>, end: i64, quote: f64) -> Option<i64> {
        if d.cfg.pullback_rules.is_empty() {
            return None;
        }
        let step = i64::from(d.cfg.context.interval);
        let need = (end - i64::from(d.cfg.allocation.lookback_secs)).div_euclid(step) * step;
        if need >= self.primary.start {
            return None;
        }
        self.legs()
            .any(|f| {
                f.pending.is_none()
                    && f.active
                        .as_ref()
                        .is_some_and(|a| a.stage == 0 && a.pullback_due(d, end as f64, quote))
                    && !f.prior.iter().any(|r| r[0] == need as f64)
            })
            .then_some(need)
    }
    pub fn before_start(&mut self, at: i64, price: f64) -> Result<()> {
        ensure!(
            at < self.primary.start && price.is_finite() && price > 0.,
            "回踩历史价格无效"
        );
        for f in self.legs_mut() {
            let i = f.prior.partition_point(|v| v[0] < at as f64);
            if f.prior.get(i).is_none_or(|v| v[0] != at as f64) {
                f.prior.insert(i, [at as f64, price]);
            }
        }
        Ok(())
    }
}
