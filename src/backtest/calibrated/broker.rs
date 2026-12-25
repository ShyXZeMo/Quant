//! Replay broker. A receipt commits the last consumed print only when accepted.
//! A canceled increase never spends future liquidity.
use super::input::Tape;
use crate::engine::layered::Decisions;
use anyhow::{Result, ensure};

#[derive(Clone, Copy)]
pub(super) struct Fill {
    pub at: f64,
    pub value: f64,
    pub next: usize,
    pub fallback: bool,
}

impl Tape {
    fn covered(&self, from: f64, to: f64) -> bool {
        let bucket = |v: f64| ((v as i64 - self.start) / self.step) as usize;
        self.coverage
            .get(bucket(from)..=bucket(to))
            .is_some_and(|slice| !slice.contains(&0))
    }

    pub fn market(
        &mut self,
        d: &Decisions<'_>,
        send: f64,
        side: f64,
        units: f64,
        cursor: usize,
        until: f64,
    ) -> Result<Option<Fill>> {
        if send >= until {
            return Ok(None);
        }
        let start = (send * 1e6).round_ties_even();
        let first = cursor.max(self.trades.lower(start)?);
        let mut done = 0.;
        let mut value = 0.;
        let mut initial = 0.;
        let window = f64::from(d.cfg.costs.fill_window_secs) * 1e6;
        for i in first..self.trades.len {
            let [stamp, mid, available] = self.trades.row(i)?;
            let now = stamp / 1e6;
            if stamp - start > window || now >= until {
                break;
            }
            if i == first {
                initial = now;
            }
            let portion = available.min(units - done);
            done += portion;
            value += portion * d.execution_price(mid, side);
            if done >= units - 1e-10 * units.min(1.) {
                if !self.covered(start / 1e6, now) {
                    break;
                }
                ensure!(
                    self.funding.through(initial) == self.funding.through(now),
                    "合并成交跨越了资金费结算时点，需要更细的回执"
                );
                ensure!(value > 0., "逐笔成交价格低于最小价位");
                return Ok(Some(Fill {
                    at: now,
                    value,
                    next: i + 1,
                    fallback: false,
                }));
            }
        }
        ensure!(
            d.cfg.costs.allow_open_fallback,
            "逐笔窗口缺少足够的成交量，策略未启用首笔价格补位"
        );
        let first = self.bars.lower(send)?;
        for i in first..self.bars.len {
            let [_, _, at, open, ..] = self.bars.row(i)?;
            if at >= until {
                break;
            }
            if at >= send {
                let value = units * d.execution_price(open, side);
                ensure!(value > 0., "补位成交价格低于最小价位");
                return Ok(Some(Fill {
                    at,
                    value,
                    next: cursor,
                    fallback: true,
                }));
            }
        }
        Ok(None)
    }
}
