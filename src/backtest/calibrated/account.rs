//! Signed cash transfers at actual aggregate fill times. Funding is settled
//! before a mark at the same instant, never inferred from the next bar.
use super::input::Tape;
pub(super) use crate::engine::layered::balance::Balance;
use anyhow::{Result, ensure};

impl Balance {
    /// Returns the first maintenance breach. The proposed future receipt has
    /// not been booked at that point.
    pub(super) fn advance(
        &mut self,
        tape: &mut Tape,
        left: f64,
        right: f64,
        basis: f64,
    ) -> Result<Option<(f64, f64)>> {
        ensure!(right >= left, "成交时钟倒退");
        let mut i = tape.marks.upper(left)?;
        ensure!(i > 0, "入场前缺少标记价格");
        let mut mark = tape.marks.row(i - 1)?;
        let f = &tape.funding;
        let mut j = f.through(left);
        let mut paid = 0.;
        loop {
            let next = if i < tape.marks.len {
                tape.marks.row(i)?
            } else {
                [f64::INFINITY, 0.]
            };
            let fund_at = f.0.get(j).map_or(f64::INFINITY, |v| v[0]);
            let t = next[0].min(fund_at);
            if t > right {
                break;
            }
            if t == fund_at {
                let cost = self.qty() * (f.cumulative(j + 1) - f.cumulative(j));
                self.cash -= cost;
                paid += cost;
                j += 1;
            }
            self.gap = self.gap.max(t - mark[0]);
            if t == next[0] {
                i += 1;
                mark = next;
            }
            if !self.check(t, mark[1], basis) {
                self.funds += paid;
                return Ok(Some((t, mark[1])));
            }
        }
        self.funds += paid;
        self.gap = self.gap.max(right - mark[0]);
        Ok(None)
    }
}
