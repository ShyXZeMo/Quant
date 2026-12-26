//! Incremental paper broker. Never read beyond the current print. A resting
//! net target can fill only after the common passive-order tests fire.
use super::{Decisions, Flow, Reason, Step};
use crate::engine::layered::volume::Window;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Paper {
    window: Option<(u64, Window)>,
    pub fallbacks: u64,
}

impl Paper {
    pub fn instant(&mut self, d: &Decisions<'_>, flow: &mut Flow) -> Result<Option<Step>> {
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
        self.window = None;
        flow.receipt(d, t.visible, value, fee).map(Some)
    }
    pub fn print(
        &mut self,
        d: &Decisions<'_>,
        flow: &mut Flow,
        micros: i64,
        price: f64,
        units: f64,
        first: bool,
    ) -> Result<Option<Step>> {
        let Some(t) = &flow.pending else {
            return Ok(None);
        };
        ensure!(
            t.limit.is_none() && t.order.reason != Reason::Maintenance,
            "市价窗口不能代替保护限价"
        );
        let stamp = micros as f64;
        if self.window.as_ref().is_none_or(|(id, _)| *id != t.order.id) {
            let send =
                (t.requested + f64::from(d.cfg.costs.simulation.latency_secs)).max(t.visible);
            let side = if t.order.buy() { 1. } else { -1. };
            self.window = Some((
                t.order.id,
                Window::new(d, send, side, t.order.remaining() as f64 * d.lot),
            ));
        }
        let w = &mut self.window.as_mut().unwrap().1;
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
            if !w.print(d, stamp, price, units)? {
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
        self.window = None;
        flow.receipt(d, at, value, value * d.fee).map(Some)
    }
}
