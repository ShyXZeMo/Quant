//! A price-volume window consumes complete prints in exchange order. It
//! produces a single receipt only after the requested quantity was covered.
//! No print can be both a price observation and an earlier fill.
use super::Decisions;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Window {
    pub start: f64,
    pub deadline: f64,
    pub first: Option<f64>,
    pub value: f64,
    pub filled: f64,
    units: f64,
    side: f64,
}
impl Window {
    pub fn new(d: &Decisions<'_>, send: f64, side: f64, units: f64) -> Self {
        let start = (send * 1e6).round_ties_even();
        Self {
            start,
            deadline: start + f64::from(d.cfg.costs.fill_window_secs) * 1e6,
            units,
            side,
            first: None,
            value: 0.,
            filled: 0.,
        }
    }
    pub fn print(
        &mut self,
        d: &Decisions<'_>,
        micros: f64,
        mid: f64,
        available: f64,
    ) -> Result<bool> {
        ensure!(
            micros >= self.start && micros <= self.deadline && mid > 0. && available > 0.,
            "成交不在有效逐笔窗口"
        );
        self.first.get_or_insert(micros / 1e6);
        let portion = available.min(self.units - self.filled);
        self.filled += portion;
        self.value += portion * d.execution_price(mid, self.side);
        if self.filled >= self.units - 1e-10 * self.units.min(1.) {
            ensure!(self.value > 0., "逐笔成交价格低于最小价位");
            return Ok(true);
        }
        Ok(false)
    }
    /// The feed stopped after part of the quantity had been observed.
    /// Limit the estimated cost to the missing quantity. This is separate
    /// from a strategy's explicit full-order fallback on a thin market.
    pub(super) fn estimate_tail(&self, d: &Decisions<'_>, open: f64) -> Result<f64> {
        let px = d.execution_price(open, self.side);
        ensure!(px > 0., "K 线估算成交价低于最小价位");
        Ok(self.value + (self.units - self.filled).max(0.) * px)
    }
    pub fn fallback(&self, d: &Decisions<'_>, open: f64) -> Result<f64> {
        ensure!(
            d.cfg.costs.allow_open_fallback,
            "逐笔窗口缺少足够的成交量，策略未启用首笔价格补位"
        );
        let value = self.units * d.execution_price(open, self.side);
        ensure!(value > 0., "补位成交价格低于最小价位");
        Ok(value)
    }
}
