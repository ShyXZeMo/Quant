//! Signed cash transfers at actual aggregate fill times. Funding is settled
//! before a mark at the same instant, never inferred from the next bar.
use super::input::Tape;
use crate::engine::Equity;
use anyhow::{Result, ensure};

pub(super) struct Balance {
    pub cash: f64,
    pub peak: f64,
    pub drawdown: f64,
    pub trough: f64,
    pub cushion: f64,
    pub gap: f64,
    pub lots: i64,
    pub funds: f64,
    pub fees: f64,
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
            cushion: f64::INFINITY,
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
        self.cushion = f64::INFINITY;
        self.gap = 0.;
        self.funds = 0.;
        self.fees = 0.;
    }
    fn qty(&self) -> f64 {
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

    /// Returns the first maintenance breach. The proposed future receipt has
    /// not been booked at that point.
    pub fn advance(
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
