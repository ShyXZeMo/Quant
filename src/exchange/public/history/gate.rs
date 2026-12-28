//! A short, closed interval for chart reconstruction. The exchange's page
//! boundary is a second, not an ID. In a busy second we must count every
//! returned record, even a non-market transfer, before requesting a new page.
use super::{Venue, trade, trade_id, trade_rows};
use crate::{
    domain::{Bar, Instrument},
    market::collector,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Duration;

const PAGE: usize = 1000;

// Gate checks the *from* timestamp, including the overlap used for
// confirmation. Leave room for clock skew, queued requests and pagination.
pub(crate) fn archive_only(from: i64, now: i64) -> bool {
    from <= now - 180 * 86_400 + 300
}

struct Backward<'a> {
    inst: &'a Instrument,
    step: i64,
    from: i64,
    before: i64,
    offset: usize,
    oldest: Option<(i64, u64)>,
    newest: Option<i64>,
    contiguous: bool,
    slots: Vec<Option<(Bar, f64)>>,
}

impl<'a> Backward<'a> {
    fn new(inst: &'a Instrument, step: u32, from: i64, until: i64) -> Result<Self> {
        let step = i64::from(step);
        ensure!(
            matches!(step, 1 | 5 | 10 | 30 | 60)
                && inst.exchange == "gate"
                && from >= 1_514_764_800
                && from % step == 0
                && until % step == 0
                && until > from
                && until - from <= 3600,
            "逐笔合成范围无效"
        );
        Venue::Gate.contract(&inst.symbol)?;
        Ok(Self {
            inst,
            step,
            from,
            before: until,
            offset: 0,
            oldest: None,
            newest: None,
            contiguous: true,
            slots: vec![None; ((until - from) / step) as usize],
        })
    }
    fn url(&self) -> String {
        format!(
            "https://api.gateio.ws/api/v4/futures/usdt/trades?contract={}&from={}&to={}&limit={PAGE}&offset={}",
            self.inst.symbol, self.from, self.before, self.offset
        )
    }
    fn append(&mut self, body: &[u8]) -> Result<bool> {
        let step = self.step;
        let value: Value = serde_json::from_slice(body)?;
        let rows = trade_rows(Venue::Gate, &value)?;
        ensure!(rows.len() <= PAGE, "逐笔页过长");
        let mut last = 0;
        let mut count = 0;
        for row in rows {
            let id = trade_id(Venue::Gate, row)?;
            let us = row["create_time_us"].as_i64().context("缺少原始成交时间")?;
            let sec = us / 1_000_000;
            ensure!(
                sec >= self.from
                    && sec < self.before
                    && self.oldest.is_none_or(|(t, n)| us <= t && id < n),
                "逐笔分页时间或顺序不一致"
            );
            self.newest.get_or_insert(sec);
            if self
                .oldest
                .is_some_and(|(_, n)| n.checked_sub(1) != Some(id))
            {
                self.contiguous = false;
            }
            self.oldest = Some((us, id));
            count = if last == sec { count + 1 } else { 1 };
            last = sec;
            let Some(print) = trade(
                Venue::Gate,
                &self.inst.symbol,
                self.inst.contract_size,
                id,
                row,
            )?
            else {
                continue;
            };
            let at = (sec - self.from) / step;
            let (bar, first) = self.slots[at as usize].get_or_insert_with(|| {
                (
                    Bar {
                        ts: self.from + (at + 1) * step,
                        high: print.price,
                        low: print.price,
                        close: print.price,
                        ..Default::default()
                    },
                    0.,
                )
            });
            bar.open = print.price;
            *first = us as f64 / 1e6;
            bar.high = bar.high.max(print.price);
            bar.low = bar.low.min(print.price);
            bar.volume += print.volume;
        }
        if rows.len() < PAGE {
            return Ok(true);
        }
        self.offset = if self.before == last + 1 {
            self.offset + count
        } else {
            count
        };
        self.before = last + 1;
        Ok(false)
    }

    fn finish(self, previous: f64) -> Result<Vec<(Bar, f64)>> {
        let step = self.step;
        let mut prev = previous;
        let mut out = Vec::with_capacity(self.slots.len());
        for (i, row) in self.slots.into_iter().enumerate() {
            let ts = self.from + (i as i64 + 1) * step;
            // A completed page with no matches in the bucket has zero size
            // and no opening trade. Never backfill it with the next trade.
            let (bar, first) = row.unwrap_or((
                Bar {
                    ts,
                    open: prev,
                    close: prev,
                    high: prev,
                    low: prev,
                    ..Default::default()
                },
                ts as f64,
            ));
            bar.validate(step as u32)?;
            prev = bar.close;
            out.push((bar, first));
        }
        Ok(out)
    }
}

pub(crate) async fn closed(
    inst: &Instrument,
    step: u32,
    from: i64,
    until: i64,
    previous: f64,
) -> Result<Vec<(Bar, f64)>> {
    read(inst, step, from, until).await?.finish(previous)
}

// A second, overlapping page range must include a trade on either side
// of the challenged window. Strict ID continuity is additional evidence
// here, not a general assumption about all public market feeds.
pub(crate) async fn confirm_volume(
    inst: &Instrument,
    step: u32,
    from: i64,
    previous: f64,
    expected: &[(Bar, f64)],
) -> Result<()> {
    let end = from + 300;
    let window = read(inst, step, from - 60, end + 60).await?;
    ensure!(
        window.contiguous
            && window.oldest.is_some_and(|(us, _)| us / 1_000_000 < from)
            && window.newest.is_some_and(|t| t >= end),
        "成交量不一致且无法证明相邻成交连续"
    );
    let rows = window.finish(previous)?;
    let offset = 60 / step as usize;
    ensure!(
        expected.len() == 300 / step as usize
            && rows.get(offset..offset + expected.len()) == Some(expected),
        "独立复读的公开成交与补算行情不一致"
    );
    Ok(())
}

async fn read(inst: &Instrument, step: u32, from: i64, until: i64) -> Result<Backward<'_>> {
    let mut window = Backward::new(inst, step, from, until)?;
    let now = chrono::Utc::now().timestamp();
    ensure!(!archive_only(from, now), "该成交区间应使用 Gate 官方归档");
    ensure!(until <= now, "历史成交窗口未收盘");
    let client = collector::client()?;
    for _ in 0..3000 {
        // One chart repair at a time, separately paced from quote reads.
        tokio::time::sleep(Duration::from_millis(220)).await;
        let bytes = collector::get(&client, &window.url()).await?;
        if window.append(&bytes)? {
            return Ok(window);
        }
    }
    anyhow::bail!("成交页数超限，保留原补算进度")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_includes_confirmation_overlap_and_a_clock_margin() {
        let t = 1_766_856_630;
        let now = t + 180 * 86400;
        assert!(archive_only(t, now));
        assert!(archive_only(t + 300, now));
        assert!(!archive_only(t + 301, now));
        assert!(archive_only(t + 301 - 60, now));
    }
    use serde_json::json;
    #[test]
    fn repeated_second_pages_keep_first_and_last_without_future_prices() -> Result<()> {
        let inst = Instrument {
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
            tick_size: 0.01,
            lot_size: 0.01,
            contract_size: 0.01,
        };
        let t = 1_800_000_000;
        let mut b = Backward::new(&inst, 10, t, t + 30)?;
        let print = |id: u64, sec: i64, price: u32| json!({"contract":"ETH_USDT","size":"1","price":price.to_string(),"id":id,"create_time_ms":(t+sec) as f64+0.25,"create_time_us":(t+sec)*1_000_000+250_000});
        let page = |n: u64| {
            serde_json::to_vec(&(0..1000).map(|i| print(n - i, 12, 15)).collect::<Vec<_>>())
                .unwrap()
        };
        assert!(!b.append(&page(3050))?);
        assert_eq!((b.before, b.offset), (t + 13, 1000));
        assert!(!b.append(&page(2050))?);
        assert_eq!(b.offset, 2000);
        let mut transfer = print(1050, 12, 99);
        transfer["is_internal"] = json!(true);
        assert!(b.append(&serde_json::to_vec(&[transfer, print(1049, 10, 13)])?)?);
        assert!(
            b.append(&serde_json::to_vec(&[print(1049, 10, 13)])?)
                .is_err()
        );
        let rows = b.finish(12.)?;
        assert_eq!(
            (rows[0].0.close, rows[0].0.volume, rows[0].1),
            (12., 0., (t + 10) as f64)
        );
        assert_eq!(
            (rows[1].0.open, rows[1].0.high, rows[1].0.close, rows[1].1),
            (13., 15., 15., (t + 10) as f64 + 0.25)
        );
        assert!((rows[1].0.volume - 20.01).abs() < 1e-9);
        assert_eq!((rows[2].0.close, rows[2].0.volume), (15., 0.));
        Ok(())
    }
}
