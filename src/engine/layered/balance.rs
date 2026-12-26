//! Cash accounting shared by replay and streaming execution. Prices and
//! fees are supplied by the broker, never inferred from a future bar.
use super::{Decisions, path::Basket};
use crate::engine::{Equity, Fill, Order, Reason};
use anyhow::{Result, ensure};

pub(crate) struct Execution {
    pub at: f64,
    pub mark: f64,
    pub value: f64,
    pub fee: f64,
    pub change: i64,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Balance {
    pub cash: f64,
    pub peak: f64,
    pub drawdown: f64,
    pub trough: f64,
    pub cushion: f64,
    pub gap: f64,
    pub lots: i64,
    pub funds: f64,
    pub fees: f64,
    #[serde(skip)]
    pub extrema: Vec<Equity>,
    rate: f64,
    lot_size: f64,
}

impl Balance {
    pub fn new(capital: f64, rate: f64, lot_size: f64) -> Self {
        Self {
            cash: capital,
            peak: capital,
            drawdown: 0.,
            trough: capital,
            cushion: f64::MAX,
            gap: 0.,
            lots: 0,
            funds: 0.,
            fees: 0.,
            extrema: vec![],
            rate,
            lot_size,
        }
    }
    pub fn start(&mut self) {
        self.trough = self.cash;
        self.cushion = f64::MAX;
        self.gap = 0.;
        self.funds = 0.;
        self.fees = 0.;
    }
    pub fn qty(&self) -> f64 {
        self.lots as f64 * self.lot_size
    }
    pub fn point(&self, at: f64, mark: f64, close: f64, basis: f64) -> Equity {
        let equity = self.cash + self.qty() * mark;
        Equity {
            ts: at as i64,
            visible_at: at.ceil() as i64,
            close,
            mark,
            cash: self.cash + self.qty() * basis,
            equity,
            drawdown_pct: 100. * (1. - equity / self.peak).max(0.),
            long_lots: self.lots.max(0),
            short_lots: (-self.lots).max(0),
        }
    }
    pub fn check(&mut self, at: f64, mark: f64, basis: f64) -> bool {
        let equity = self.cash + self.qty() * mark;
        let higher = equity > self.peak;
        self.peak = self.peak.max(equity);
        let drawdown = 100. * (1. - equity / self.peak);
        if higher || drawdown > self.drawdown || equity < self.trough {
            self.extrema.push(self.point(at, mark, mark, basis));
        }
        self.drawdown = self.drawdown.max(drawdown);
        self.trough = self.trough.min(equity);
        let buffer = equity - self.qty().abs() * mark * self.rate;
        self.cushion = self.cushion.min(buffer);
        buffer > 0.
    }

    pub fn apply(
        &mut self,
        d: &Decisions<'_>,
        basket: &mut Basket,
        order: &Order,
        x: Execution,
    ) -> Result<(Fill, Equity, bool)> {
        let dir = basket.dir();
        let units = x.change.unsigned_abs() as f64 * d.lot;
        let price = x.value / units;
        // In a shared account the first liquidated leg settles at the mark.
        // The last one exhausts the remaining account cash exactly once.
        let exhausted = if order.reason == Reason::Maintenance {
            d.room.map_or(Some(0.), |room| room.liquidation_cash)
        } else {
            None
        };
        let old = if basket.bought == 0 {
            0.
        } else {
            basket.value / (basket.bought as f64 * d.lot)
        };
        let realized = if let Some(cash) = exhausted {
            cash - self.point(x.at, price, price, old).cash
        } else if x.change < 0 {
            dir * (price - old) * units
        } else {
            0.
        };
        ensure!(
            x.fee.is_finite()
                && price.is_finite()
                && price > 0.
                && x.mark > 0.
                && order.remaining() == x.change.abs()
                && order.side == basket.reference.side(),
            "成交与分仓意图不符"
        );
        let action = basket.record(d, x.at, x.change, x.value)?;
        ensure!(action == order.action, "成交方向或档位与分仓意图不符");
        let basis = basket.value / (basket.bought as f64 * d.lot);
        self.fees += x.fee;
        let direction = if x.change > 0 { dir } else { -dir };
        self.cash -= direction * x.value + x.fee;
        self.lots = basket.open() * i64::from(basket.reference.entry.side);
        if let Some(cash) = exhausted {
            self.cash = cash;
        }
        let healthy = self.check(x.at, x.mark, basis);
        let point = self.point(x.at, x.mark, price, basis);
        Ok((
            Fill {
                order_id: order.id,
                signal_at: order.signal_at,
                at: point.ts,
                visible_at: point.visible_at,
                action,
                side: order.side,
                reason: order.reason,
                lots: x.change.abs(),
                remaining: 0,
                units,
                price,
                fee: x.fee,
                realized,
                trade_net: (basket.open() == 0).then_some(self.cash - basket.equity),
                cash: point.cash,
            },
            point,
            healthy,
        ))
    }
}
