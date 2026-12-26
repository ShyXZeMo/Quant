//! One exchange dispatcher for both strategy engines. Neither adapter owns
//! credentials. The dispatcher alone signs requests and verifies receipts.
use super::{ExternalFill, PositionMode, Session, Side};
use crate::{
    config::Simulation, domain::Instrument, engine::layered::stream::Flow, strategy::layers::Policy,
};
use anyhow::{Context, Result, ensure};

pub(super) struct Terms<'a> {
    pub instrument: &'a Instrument,
    pub mode: PositionMode,
    pub leverage: u16,
    pub simulation: &'a Simulation,
    pub step: u32,
    pub exit: Option<f64>,
}
pub(super) trait Route {
    fn terms(&self) -> Terms<'_>;
    fn exposure_after(&self, receipts: &[ExternalFill]) -> Result<[i64; 2]>;
    fn initial_stop(&self, side: Side, receipts: &[ExternalFill]) -> Result<f64>;
}
impl Route for Session {
    fn terms(&self) -> Terms<'_> {
        let j = self.job();
        Terms {
            instrument: &j.instrument,
            mode: PositionMode::required(j.strategy.hedge),
            leverage: j.strategy.leverage,
            simulation: &j.simulation,
            step: j.data.interval_secs,
            exit: None,
        }
    }
    fn exposure_after(&self, fills: &[ExternalFill]) -> Result<[i64; 2]> {
        Session::exposure_after(self, fills)
    }
    fn initial_stop(&self, side: Side, fills: &[ExternalFill]) -> Result<f64> {
        Session::initial_stop(self, side, fills)
    }
}

pub(super) struct Layered<'a> {
    pub instrument: &'a Instrument,
    pub cfg: &'a Policy,
    pub flow: &'a Flow,
}
impl Route for Layered<'_> {
    fn terms(&self) -> Terms<'_> {
        Terms {
            instrument: self.instrument,
            mode: PositionMode::required(false),
            leverage: self.cfg.context.leverage,
            simulation: &self.cfg.costs.simulation,
            step: self.cfg.context.interval,
            exit: self.flow.pending.as_ref().and_then(|t| t.limit),
        }
    }
    fn exposure_after(&self, fills: &[ExternalFill]) -> Result<[i64; 2]> {
        let current = self.flow.balance.lots;
        let mut lots = [current.max(0), (-current).max(0)];
        if fills.is_empty() {
            return Ok(lots);
        }
        let order = &self
            .flow
            .pending
            .as_ref()
            .context("找不到当前分仓委托")?
            .order;
        let total = fills.iter().try_fold(0i64, |n, r| {
            ensure!(
                r.receipt.order_id == order.id && r.receipt.lots > 0,
                "交易所回执与分仓委托不匹配"
            );
            n.checked_add(r.receipt.lots).context("回执总量越界")
        })?;
        ensure!(total <= order.remaining(), "成交数量超过分仓委托");
        let leg = &mut lots[order.side.index()];
        *leg = leg
            .checked_add(if order.action.increase() {
                total
            } else {
                -total
            })
            .context("持仓数量越界")?;
        ensure!(*leg >= 0, "减仓超过已确认数量");
        Ok(lots)
    }
    fn initial_stop(&self, side: Side, _: &[ExternalFill]) -> Result<f64> {
        let r = &self
            .flow
            .active
            .as_ref()
            .context("分仓参照已失效")?
            .reference;
        ensure!(
            r.side() == side && r.stop > 0. && r.stop.is_finite(),
            "保护单方向或价格不匹配"
        );
        Ok(r.stop)
    }
}
