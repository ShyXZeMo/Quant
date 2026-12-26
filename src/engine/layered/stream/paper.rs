//! Incremental paper broker. Never read beyond the current print. A resting
//! net target can fill only after the common passive-order tests fire.
use super::{Decisions, Flow, Reason, Report};
use crate::engine::layered::volume::Window;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Trade {
    pub micros: i64,
    pub price: f64,
    pub units: f64,
    pub first: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Paper {
    windows: [Option<(u64, Window)>; 2],
    pub fallbacks: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    bars: bool,
}

impl Paper {
    pub(crate) fn new(mode: crate::market::policy::Matching) -> Self {
        Self {
            bars: mode == crate::market::policy::Matching::Bars,
            ..Self::default()
        }
    }
    pub fn immediate(&mut self, d: &Decisions<'_>, flow: &Flow) -> Result<Option<Report>> {
        let Some(t) = &flow.pending else {
            return Ok(None);
        };
        let price = match t.order.reason {
            Reason::NetTarget => t.limit.expect("net exit has a limit"),
            Reason::Maintenance => flow.mark,
            _ => return Ok(None),
        };
        let value = t.order.remaining() as f64 * d.lot * price;
        let fee = if t.order.reason == Reason::Maintenance {
            0.
        } else {
            d.fee * value
        };
        self.windows[t.order.side.index()] = None;
        Ok(Some(Report {
            order_id: t.order.id,
            at: t.visible,
            value,
            fee,
            observed: None,
        }))
    }
    /// An opening in a historical coverage gap has no reliable volume.
    /// Retain the value of all confirmed prints, and never apply this
    /// approximation to live exchange receipts.
    pub(crate) fn estimate(
        &mut self,
        d: &Decisions<'_>,
        flow: &Flow,
        trade: Trade,
    ) -> Result<Option<Report>> {
        let Some(t) = &flow.pending else {
            return Ok(None);
        };
        let send = (t.requested + f64::from(d.cfg.costs.simulation.latency_secs)).max(t.visible);
        if !trade.first || (trade.micros as f64) < (send * 1e6).round_ties_even() {
            return Ok(None);
        }
        ensure!(
            t.limit.is_none() && t.order.reason != Reason::Maintenance,
            "不能按首价估算限价单或强平"
        );
        let at = trade.micros as f64 / 1e6;
        let slot = &mut self.windows[t.order.side.index()];
        let value = if let Some((id, window)) = slot
            && *id == t.order.id
        {
            ensure!(
                !window
                    .first
                    .is_some_and(|first| flow.settled.is_some_and(|ts| ts > first && ts <= at)),
                "合并成交跨越资金费结算时点，需要更细的回执"
            );
            window.estimate_tail(d, trade.price)?
        } else {
            let side = if t.order.buy() { 1. } else { -1. };
            t.order.remaining() as f64 * d.lot * d.execution_price(trade.price, side)
        };
        ensure!(value > 0., "K 线估算成交价低于最小价位");
        *slot = None;
        Ok(Some(Report {
            order_id: t.order.id,
            at,
            value,
            fee: value * d.fee,
            observed: None,
        }))
    }

    pub fn observe(
        &mut self,
        d: &Decisions<'_>,
        flow: &Flow,
        trade: &mut Trade,
    ) -> Result<Option<Report>> {
        let Trade {
            micros,
            price,
            units,
            first,
        } = *trade;
        let Some(t) = &flow.pending else {
            return Ok(None);
        };
        ensure!(
            t.limit.is_none() && t.order.reason != Reason::Maintenance,
            "市价窗口不能代替保护限价"
        );
        let stamp = micros as f64;
        if self.bars {
            return self.estimate(d, flow, *trade);
        }
        let slot = &mut self.windows[t.order.side.index()];
        if slot.as_ref().is_none_or(|(id, _)| *id != t.order.id) {
            let send =
                (t.requested + f64::from(d.cfg.costs.simulation.latency_secs)).max(t.visible);
            let side = if t.order.buy() { 1. } else { -1. };
            *slot = Some((
                t.order.id,
                Window::new(d, send, side, t.order.remaining() as f64 * d.lot),
            ));
        }
        let w = &mut slot.as_mut().unwrap().1;
        if stamp < w.start {
            return Ok(None);
        }
        let at = stamp / 1e6;
        let value = if stamp > w.deadline {
            ensure!(
                d.cfg.costs.allow_open_fallback,
                "逐笔成交量不足，策略未启用首笔补位"
            );
            // A live paper session cannot go back in time to an earlier open.
            if !first {
                return Ok(None);
            }
            self.fallbacks += 1;
            w.fallback(d, price)?
        } else {
            if units <= 0. {
                return Ok(None);
            }
            let before = w.filled;
            let complete = w.print(d, stamp, price, units)?;
            trade.units = (units - (w.filled - before)).max(0.);
            if !complete {
                return Ok(None);
            }
            ensure!(
                !flow
                    .settled
                    .is_some_and(|t| t > w.first.unwrap() && t <= at),
                "合并成交跨越资金费结算时点，需要更细的回执"
            );
            w.value
        };
        *slot = None;
        Ok(Some(Report {
            order_id: t.order.id,
            at,
            value,
            fee: value * d.fee,
            observed: None,
        }))
    }
    #[cfg(test)]
    pub fn instant(
        &mut self,
        d: &Decisions<'_>,
        flow: &mut Flow,
    ) -> Result<Option<crate::engine::Step>> {
        self.immediate(d, flow)?
            .map(|r| flow.confirm(d, r))
            .transpose()
    }
    #[cfg(test)]
    pub fn print(
        &mut self,
        d: &Decisions<'_>,
        flow: &mut Flow,
        micros: i64,
        price: f64,
        units: f64,
        first: bool,
    ) -> Result<Option<crate::engine::Step>> {
        self.observe(
            d,
            flow,
            &mut Trade {
                micros,
                price,
                units,
                first,
            },
        )?
        .map(|r| flow.confirm(d, r))
        .transpose()
    }
}
