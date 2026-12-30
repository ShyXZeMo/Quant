//! The ledger moves only on receipts and funding. Monetary postings round to 1e-8 USDT.
use super::{Action, Equity, Fill, Order, Receipt};
use crate::{
    config::Job,
    domain::{Bar, Side},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub fn money(x: f64) -> f64 {
    (x * 1e8).round() / 1e8
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub fills: u64,
    pub completed: u64,
    pub wins: u64,
    pub losses: u64,
    pub fees: f64,
    pub funding: f64,
    pub realized: f64,
    pub win_r: f64,
    pub loss_r: f64,
    pub peak_equity: f64,
    pub max_drawdown_pct: f64,
    pub maintenance_calls: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Position {
    pub opened_at: i64,
    /// Distinguish two positions opened during the same UTC second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_order: Option<u64>,
    pub last_add: i64,
    pub lots: i64,
    pub budget: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pilot_incomplete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pilot_price: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub add_consumed: bool,
    pub avg: f64,
    pub stop: Option<f64>,
    pub target: Option<f64>,
    pub adds: u16,
    pub reduced: usize,
    pub peak: f64,
    pub armed: bool,
    pub fees: f64,
    pub funding: f64,
    pub banked: f64,
    pub initial_risk: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection: Option<super::adaptive::Protection>,
}

impl Position {
    pub(crate) fn funding_key(&self) -> i64 {
        self.opening_order.map_or(-self.opened_at, |v| v as i64)
    }
    pub fn pnl(&self, side: Side, price: f64, unit: f64) -> f64 {
        (price - self.avg) * side.sign() * self.lots as f64 * unit
    }

    pub fn tighten(&mut self, side: Side, price: f64) {
        if self.stop.is_none_or(|old| (price - old) * side.sign() > 0.) {
            self.stop = Some(price);
        }
    }

    pub(super) fn increase(&mut self, job: &Job, order: &Order, r: &Receipt) {
        let side = order.side;
        if self.lots == 0 {
            self.opened_at = r.at;
            self.opening_order = Some(r.order_id);
            self.protection = order.intent.map(Into::into);
        }
        if order.action == Action::Add && order.filled == 0 {
            self.adds += 1;
        }
        self.last_add = r.at;
        self.budget = order.budget_lots;
        if order.action == Action::Open && job.strategy.stages.reserve_risk_usdt.is_some() {
            // A cancelled pilot remainder must not silently become an add.
            self.pilot_incomplete = r.lots < order.remaining();
        }
        self.avg =
            (self.avg * self.lots as f64 + r.price * r.lots as f64) / (self.lots + r.lots) as f64;
        self.lots += r.lots;
        if job.strategy.stages.deep_pullback_pct.is_some() {
            if order.action == Action::Open {
                self.pilot_price = Some(self.avg);
            }
            if order.action == Action::Add && r.lots == order.remaining() && self.adds == 1 {
                // A partial or canceled add cannot unlock the next stage.
                self.add_consumed = false;
            }
        }
        self.peak = 0.;
        self.armed = false;
        // Bounded ATR exits are anchored to the filled pilot. Subsequent
        // reserve fills must not move either initial level away.
        let bands = job
            .strategy
            .stages
            .adaptive
            .as_ref()
            .filter(|a| a.atr_exits.is_some());
        let pilot = bands
            .zip(order.intent)
            .and_then(|(cfg, i)| cfg.distances(i.atr, self.avg));
        if let Some(a) = self.protection.as_mut() {
            a.funding_per_unit *= (self.lots - r.lots) as f64 / self.lots as f64;
            a.opened += r.lots;
            if let (Some(i), Some(d), Some(cfg)) =
                (order.intent, order.take_pct, &job.strategy.stages.adaptive)
                && !cfg.fixed_take
            {
                a.target_distance =
                    Some(pilot.map_or(i.price * d / 100., |(_, take)| self.avg * take / 100.));
            }
            if order.action == Action::Add && self.adds >= job.strategy.stages.max_adds {
                a.reserve = false;
            }
        }
        if let Some(d) = order.stop_pct {
            let (anchor, d) = pilot.map_or_else(
                || (order.intent.map_or(self.avg, |i| i.price), d),
                |(stop, _)| (self.avg, stop),
            );
            let stop = job
                .instrument
                .round_price(anchor * (1. - side.sign() * d / 100.), side == Side::Long);
            let stop = if order.action == Action::Add && self.protection.is_some() {
                self.stop.unwrap_or(stop)
            } else {
                stop
            };
            self.tighten(side, stop);
            self.initial_risk += (r.price - stop).abs() * r.lots as f64 * job.instrument.units();
        }
        if let Some(d) = order.take_pct
            && !(order.action == Action::Add && bands.is_some_and(|a| !a.fixed_take))
        {
            let target = self
                .protection
                .as_ref()
                .and_then(|a| a.target_distance)
                .map_or_else(
                    || self.avg * (1. + side.sign() * d / 100.),
                    |distance| self.avg + side.sign() * distance,
                );
            self.target = Some(job.instrument.round_price(target, side == Side::Long));
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Leg {
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<super::lots::Part>,
    pub order: Option<Order>,
    pub cooldown_until: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub cash: f64,
    pub legs: [Leg; 2],
    pub stats: Stats,
    pub paused: bool,
    pub liquidating: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performance: Option<Box<super::Monitor>>,
    pub next_id: u64,
    day: i64,
    day_equity: f64,
    consecutive_losses: u32,
    #[serde(default, skip_serializing_if = "zero")]
    pub(super) loss_sequence: u32,
    #[serde(default, skip_serializing_if = "zero")]
    lot_daily: u32,
}

fn zero(n: &u32) -> bool {
    *n == 0
}
impl Account {
    pub fn new(capital: f64) -> Self {
        Self {
            cash: capital,
            legs: Default::default(),
            stats: Stats {
                peak_equity: capital,
                ..Stats::default()
            },
            paused: false,
            liquidating: false,
            performance: None,
            next_id: 1,
            day: -1,
            day_equity: capital,
            consecutive_losses: 0,
            loss_sequence: 0,
            lot_daily: 0,
        }
    }

    pub fn orders(&self) -> impl Iterator<Item = &Order> {
        self.legs.iter().filter_map(|l| l.order.as_ref())
    }
    pub fn lots(&self, side: Side) -> i64 {
        self.legs[side.index()]
            .position
            .as_ref()
            .map_or(0, |p| p.lots)
    }
    pub fn equity(&self, mark: f64, unit: f64) -> f64 {
        self.cash
            + Side::BOTH
                .iter()
                .map(|&s| {
                    self.legs[s.index()]
                        .position
                        .as_ref()
                        .map_or(0., |p| p.pnl(s, mark, unit))
                })
                .sum::<f64>()
    }
    pub fn gross(&self, mark: f64, unit: f64) -> f64 {
        (self.lots(Side::Long) + self.lots(Side::Short)) as f64 * mark * unit
    }

    /// When sizing, reserve all unfilled entry orders. At execution only settled
    /// positions consume margin, in the same order that receipts are applied.
    pub fn capacity(&self, job: &Job, side: Side, mark: f64, include_pending: bool) -> (f64, f64) {
        let risk = &job.strategy.risk;
        let unit = job.instrument.units();
        let equity = self.equity(mark, unit);
        let leverage = job.strategy.leverage as f64;
        let ceiling = risk.max_notional_usdt.unwrap_or(f64::INFINITY);
        let used = |s: Side| {
            let waiting = self.legs[s.index()]
                .order
                .as_ref()
                .filter(|order| include_pending && order.action.increase())
                .map_or(0, |o| o.remaining());
            (self.lots(s) + waiting) as f64 * mark * unit
        };
        let own = used(side);
        let gross = own + used(side.other());
        let per_leg = if let Some(pct) = risk.long_share_pct {
            let pct = if side == Side::Long { pct } else { 100. - pct };
            ceiling.min(equity * leverage) * pct / 100. - own
        } else {
            f64::INFINITY
        };
        (
            (equity - gross / leverage).max(0.),
            (ceiling - gross).min(per_leg).max(0.),
        )
    }

    pub fn apply(&mut self, job: &Job, r: &Receipt, now: i64) -> Result<Fill> {
        let leg = self
            .legs
            .iter_mut()
            .find(|l| l.order.as_ref().is_some_and(|o| o.id == r.order_id))
            .context("回执找不到有效委托")?;
        let order = leg.order.as_mut().unwrap();
        ensure!(
            r.at >= order.visible_at && r.visible_at >= r.at && r.visible_at <= now,
            "回执发生、可见或委托时点不一致"
        );
        ensure!(
            r.lots > 0
                && r.lots <= order.remaining()
                && (1e-12..=1e12).contains(&r.price)
                && r.fee.is_finite()
                && r.fee >= 0.
                && r.fee <= 1e15,
            "无效回执或数量超出剩余委托"
        );
        let rounded = job.instrument.round_price(r.price, true);
        ensure!(
            (r.price - rounded).abs() <= job.instrument.tick_size * 1e-6,
            "回执价格不符合最小步长"
        );
        let units = r.lots as f64 * job.instrument.units();
        let side = order.side;
        let realized = if order.action.increase() {
            let pos = leg.position.get_or_insert_with(Position::default);
            pos.increase(job, order, r);
            if job
                .strategy
                .execution
                .as_ref()
                .is_some_and(|c| c.lots.is_some())
            {
                super::lots::increase(&mut leg.parts, job, order, r);
                if let Some(stop) = leg.parts.last().and_then(|p| p.position.stop) {
                    pos.tighten(side, stop);
                }
            }
            0.
        } else {
            let pos = leg.position.as_mut().context("无持仓可减")?;
            ensure!(r.lots <= pos.lots, "平仓回执超过持仓量");
            if job.strategy.stages.deep_pullback_pct.is_some() {
                pos.add_consumed = true;
            }
            if leg.parts.is_empty() {
                pos.lots -= r.lots;
                money((r.price - pos.avg) * side.sign() * units)
            } else {
                super::lots::decrease(
                    &mut leg.parts,
                    job,
                    order,
                    r,
                    pos,
                    &mut self.loss_sequence,
                    &mut self.lot_daily,
                )?
            }
        };
        let p = leg.position.as_mut().unwrap();
        p.fees = money(p.fees + r.fee);
        p.banked = money(p.banked + realized);
        self.cash = money(self.cash + realized - r.fee);
        self.stats.fills += 1;
        self.stats.fees = money(self.stats.fees + r.fee);
        self.stats.realized = money(self.stats.realized + realized);
        let trade_net = (p.lots == 0).then(|| money(p.banked - p.fees - p.funding));
        if let Some(net) = trade_net {
            if let Some(policy) = &job.strategy.risk.performance {
                self.performance
                    .get_or_insert_with(Default::default)
                    .settle(policy, r.at, net);
            }
            self.stats.completed += 1;
            let multiple = if p.initial_risk > 0. {
                net / p.initial_risk
            } else {
                0.
            };
            if net > 0. {
                self.stats.wins += 1;
                self.stats.win_r += multiple;
                self.consecutive_losses = 0;
            } else {
                // Flat settlements affect the protection counter as before,
                // but they are neither winning nor losing Kelly evidence.
                self.stats.losses += u64::from(net < 0.);
                self.stats.loss_r -= multiple;
                self.consecutive_losses = self.consecutive_losses.saturating_add(1);
            }
            leg.parts.clear();
            leg.position = None;
            leg.cooldown_until = r.visible_at + i64::from(job.strategy.risk.cooldown_secs);
        }
        order.filled += r.lots;
        let fill = Fill {
            order_id: order.id,
            signal_at: order.signal_at,
            at: r.at,
            visible_at: r.visible_at,
            action: order.action,
            side,
            reason: order.reason,
            lots: r.lots,
            remaining: order.remaining(),
            price: r.price,
            units,
            fee: r.fee,
            realized,
            trade_net,
            cash: self.cash,
        };
        if order.remaining() == 0 {
            leg.order = None;
        }
        Ok(fill)
    }

    pub fn begin(&mut self, ts: i64, mark: f64, unit: f64) {
        let day = ts / 86400;
        if self.day != day {
            self.day = day;
            self.day_equity = self.equity(mark, unit);
            if let Some(m) = &mut self.performance {
                m.reset_day();
            }
            self.paused = false;
            self.lot_daily = 0;
            self.consecutive_losses = 0;
        }
    }

    pub fn mark(&mut self, job: &Job, bar: Bar) -> Result<Equity> {
        let unit = job.instrument.units();
        let mark = bar.mark();
        if let Some(bps) = bar.funding_bps {
            for side in Side::BOTH {
                if let Some(p) = &mut self.legs[side.index()].position {
                    let fee = money(p.lots as f64 * unit * mark * side.sign() * bps / 10000.);
                    p.funding = money(p.funding + fee);
                    if let Some(a) = &mut p.protection {
                        a.funding_per_unit += fee / (p.lots as f64 * unit);
                    }
                    for item in &mut self.legs[side.index()].parts {
                        item.position.funding +=
                            item.position.lots as f64 * unit * mark * side.sign() * bps / 10000.;
                    }
                    self.cash = money(self.cash - fee);
                    self.stats.funding = money(self.stats.funding + fee);
                }
            }
        }
        let equity = money(self.equity(mark, unit));
        ensure!(equity.is_finite() && self.cash.is_finite(), "账本金额溢出");
        let gross = self.gross(mark, unit);
        if !self.liquidating
            && gross > 0.
            && equity <= gross * job.simulation.maintenance_bps / 10000.
        {
            self.liquidating = true;
            self.stats.maintenance_calls += 1;
        }
        if let Some(cfg) = job
            .strategy
            .execution
            .as_ref()
            .and_then(|e| e.lots.as_ref())
            && (equity <= self.day_equity * (1. - cfg.daily_cut_pct / 100.)
                || equity >= self.day_equity * (1. + cfg.daily_lock_pct / 100.)
                || self.lot_daily >= cfg.loss_limit)
        {
            self.paused = true;
        }
        let r = &job.strategy.risk;
        if r.daily_loss_pct
            .is_some_and(|pct| equity <= self.day_equity * (1. - pct / 100.))
            || r.loss_limit
                .is_some_and(|limit| self.consecutive_losses >= limit)
        {
            self.paused = true;
        }
        self.stats.peak_equity = self.stats.peak_equity.max(equity);
        if let Some(policy) = &r.performance {
            self.paused |= self.performance.get_or_insert_with(Default::default).mark(
                policy,
                bar.ts,
                self.day_equity,
                equity,
                self.stats.peak_equity,
            );
        }
        let drawdown_pct = 100. * (1. - equity / self.stats.peak_equity);
        self.stats.max_drawdown_pct = self.stats.max_drawdown_pct.max(drawdown_pct);
        Ok(Equity {
            ts: bar.ts,
            visible_at: bar.visible(),
            close: bar.close,
            mark,
            cash: self.cash,
            equity,
            drawdown_pct,
            long_lots: self.lots(Side::Long),
            short_lots: self.lots(Side::Short),
        })
    }
}
