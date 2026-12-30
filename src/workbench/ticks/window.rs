//! Closed windows from verified exchange prints. A background observation
//! and an account session use the very same first trade and close rules.
use super::{Bar, Duration, Instrument, Print, Result, ensure, time::timeout};
use anyhow::Context;
/// At activation we must see a print on each side of the start boundary.
/// A successor is held for the next window, never used to price this one.
pub(in crate::workbench) struct Stream {
    pub raw: super::Raw,
    pub next: Option<Print>,
    pub first: Option<f64>,
    bar: Option<Bar>,
    previous: Option<f64>,
}
impl Stream {
    pub async fn subscribe(inst: &Instrument, step: u32) -> Result<Self> {
        Self::from_raw(super::raw(inst, step)?).await
    }
    pub(super) async fn from_raw(mut raw: super::Raw) -> Result<Self> {
        let first = timeout(Duration::from_secs(35), raw.recv())
            .await
            .context("实时逐笔连接超时")??;
        Ok(Self {
            raw,
            next: Some(first),
            first: None,
            bar: None,
            previous: None,
        })
    }
    pub async fn align(&mut self, start: i64) -> Result<(f64, f64)> {
        let boundary = start * 1000;
        let mut last = None;
        // Drain both broadcasts during a long pre-activation interval.
        // Only the final print before the boundary seeds the new session.
        while self.next.is_none_or(|p| p.ms < boundary) {
            if let Some(p) = self.next.take() {
                last = Some(p);
            }
            // Mark updates can be much more frequent than trades.
            self.raw.marks_through(boundary - 1)?;
            self.next = self.raw.poll(Duration::from_secs(1)).await?;
        }
        let lag = boundary + super::CLOSE_LAG_MS - chrono::Utc::now().timestamp_millis();
        if lag > 0 {
            tokio::time::sleep(Duration::from_millis(lag as u64)).await;
        }
        self.raw.marks_through(boundary - 1)?;
        if !self.raw.mark_ready(boundary) || last.is_none() {
            return Err(
                crate::workbench::quotes::Unpublished("启动边界逐笔成交或标记价".into()).into(),
            );
        }
        let mark = self.raw.seal_marks(boundary)?.price;
        let price = last.context("启动边界前无成交")?.price;
        self.previous = Some(price);
        Ok((price, mark))
    }
    pub async fn read(&mut self) -> Result<()> {
        if self.next.is_none() {
            self.next = self.raw.poll(Duration::from_millis(150)).await?;
        }
        Ok(())
    }
    pub fn push(&mut self, p: Print, end: i64) -> Result<()> {
        ensure!(p.ms < end * 1000, "下一周期成交不能计入本次收盘");
        let bar = Bar {
            ts: end,
            open: p.price,
            high: p.price,
            low: p.price,
            close: p.price,
            volume: p.volume,
            ..Default::default()
        };
        if let Some(prev) = &mut self.bar {
            prev.extend(bar);
        } else {
            self.first = Some(p.ms as f64 / 1000.);
            self.bar = Some(bar);
        }
        Ok(())
    }
    /// A copy of the unfinished sample. It can only contain prints already
    /// consumed. Never expose the end timestamp as a current observation.
    pub fn forming(&self, ms: i64) -> Result<Bar> {
        let mut b = self.bar.context("当前采样还没有成交")?;
        ensure!(ms < b.ts * 1000, "盘中成交越过采样边界");
        b.ts = ms / 1000;
        b.mark = self.raw.mark_price();
        Ok(b)
    }
    pub fn latest(&self, ms: i64) -> Result<Bar> {
        if self.bar.is_some() {
            return self.forming(ms);
        }
        let price = self.previous.context("当前采样缺少执行报价")?;
        Ok(Bar {
            ts: ms / 1000,
            open: price,
            high: price,
            low: price,
            close: price,
            mark: self.raw.mark_price(),
            ..Default::default()
        })
    }
    /// A verified successor on a continuous stream can prove a short
    /// interval had no trades. Carry the last quote with zero volume for
    /// time accounting, without inventing an opening or a fill.
    #[cfg(test)]
    pub fn finish(&mut self, end: i64, step: i64) -> Result<Window> {
        self.finish_verified(end, step, false, false)
    }
    pub fn finish_verified(
        &mut self,
        end: i64,
        step: i64,
        recovering: bool,
        held: bool,
    ) -> Result<Window> {
        ensure!(!held || recovering, "缺少新标记价格时禁止恢复交易");
        if self.first.is_some() {
            return self.close_inner(end, held);
        }
        ensure!(
            self.next.is_some_and(
                |p| p.ms >= end * 1000 && (recovering || p.ms < (end + step.max(15)) * 1000)
            ) && self.bar.is_none(),
            "采样无后续成交证明"
        );
        let previous = self.previous.context("采样缺少前收")?;
        let bar = Bar {
            ts: end,
            open: previous,
            close: previous,
            high: previous,
            low: previous,
            liquidity_lots: Some(0),
            mark: Some(self.valuation(end, held)?),
            ..Default::default()
        };
        Ok(Window {
            bar,
            first: end as f64,
            previous,
        })
    }
    fn valuation(&mut self, end: i64, held: bool) -> Result<f64> {
        Ok(if held {
            self.raw.hold_mark(end * 1000)?
        } else {
            self.raw.seal_marks(end * 1000)?
        }
        .price)
    }
    #[cfg(test)]
    pub fn close(&mut self, end: i64) -> Result<Window> {
        self.close_inner(end, false)
    }
    fn close_inner(&mut self, end: i64, held: bool) -> Result<Window> {
        let first = self.first.take().context("采样期间没有收到真实首笔成交")?;
        let mut bar = self.bar.take().context("逐笔窗口未覆盖当前周期")?;
        ensure!(
            bar.ts == end && self.next.is_some_and(|p| p.ms >= end * 1000),
            "本期缺少下一笔成交的时间证明"
        );
        bar.mark = Some(self.valuation(end, held)?);
        let previous = self
            .previous
            .replace(bar.close)
            .context("缺少上期末笔成交")?;
        Ok(Window {
            bar,
            first,
            previous,
        })
    }
}

#[derive(Clone, Copy)]
pub(in crate::workbench) struct Window {
    pub bar: Bar,
    pub first: f64,
    previous: f64,
}

impl Window {
    /// Bitget can publish a continuous candle starting at the previous
    /// close. Verify the full price envelope before accepting this convention.
    /// The order clock always sees the first actual transaction.
    pub fn verify(&self, venue: &str, tick: f64, published: Bar) -> Result<()> {
        let same = |a: f64, b: f64| (a - b).abs() < tick * 0.5;
        let prints = self.bar;
        ensure!(published.ts == prints.ts, "逐笔窗口与已发布行情时间不一致");
        if self.first == prints.ts as f64 {
            ensure!(
                prints.volume == 0.
                    && published.volume == 0.
                    && same(published.high, self.previous)
                    && same(published.low, self.previous),
                "空窗口与交易所成交量或价格不符"
            );
            return Ok(());
        }
        let carry = venue == "bitget" && same(published.open, self.previous);
        ensure!(
            same(published.open, prints.open) || carry,
            "{venue} 逐笔首价与已发布开盘价不一致，不能继续推断信号（收盘 {}，首笔 {:.3}，逐笔 {}，发布 {}，前收 {}）",
            published.ts,
            self.first,
            prints.open,
            published.open,
            self.previous
        );
        // Bitget can return the preceding version of the candle for a
        // few seconds after the boundary, even when its opening matches.
        if venue == "bitget" {
            ensure!(
                same(published.close, prints.close)
                    && same(published.high, prints.high.max(published.open))
                    && same(published.low, prints.low.min(published.open))
                    && (published.volume - prints.volume).abs() <= prints.volume * 1e-9,
                "Bitget 收盘价、高低价或成交量与逐笔窗口不一致"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitget_carry_open_requires_prior_and_verified_extrema() -> Result<()> {
        let w = Window {
            bar: Bar {
                ts: 120,
                open: 99.,
                high: 99.5,
                low: 96.,
                close: 98.,
                volume: 20.86,
                ..Default::default()
            },
            first: 61.5,
            previous: 100.,
        };
        let full = Bar {
            open: 100.,
            high: 100.,
            ..w.bar
        };
        w.verify("bitget", 0.01, full)?;
        w.verify("bitget", 0.01, w.bar)?;
        for venue in ["gate", "okx", "binance"] {
            w.verify(venue, 0.01, w.bar)?;
            assert!(w.verify(venue, 0.01, full).is_err());
        }
        for bad in [
            Bar {
                volume: 19.85,
                ..w.bar
            },
            Bar {
                close: 98.1,
                ..w.bar
            },
            Bar { ts: 180, ..full },
            Bar { open: 99.6, ..full },
            Bar {
                close: 98.1,
                ..full
            },
            Bar {
                high: 100.1,
                ..full
            },
            Bar { low: 95.9, ..full },
        ] {
            assert!(w.verify("bitget", 0.01, bad).is_err());
        }
        Ok(())
    }
}
