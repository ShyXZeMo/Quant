//! A Gate second can contain more than one page. A missing numeric ID
//! is not itself a trade. Only the public prints contribute to the clock.
use super::{Feed, Print, Venue, trade, trade_id, trade_rows};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

const PAGE: usize = 1000;
pub(crate) const MAX_PAGES: usize = 8;

pub(crate) enum Hint {
    Offset(u64),
    Verify,
    Retry,
}

impl Feed {
    /// A seek is only a hint. Normal recovery must still match both edges
    /// and every ID. Only an independently witnessed single skip within
    /// one native candle can request the more expensive reconciliation.
    pub(crate) fn gate_hint(&self, bytes: &[u8], a: Print, b: Print) -> Result<Hint> {
        if self.venue != Venue::Gate {
            return Ok(Hint::Retry);
        }
        let raw: Value = serde_json::from_slice(bytes)?;
        let rows = trade_rows(Venue::Gate, &raw)?;
        if matches!(rows.len(), 64 | PAGE) && trade_id(Venue::Gate, rows.last().unwrap())? > a.id {
            let high = trade_id(Venue::Gate, &rows[0])?;
            let offset = high.saturating_sub(b.id).saturating_sub(48);
            if (1..=(PAGE * (MAX_PAGES - 1)) as u64).contains(&offset) {
                return Ok(Hint::Offset(offset));
            }
        }
        if a.id.checked_add(2) == Some(b.id) && a.ms / 10000 == b.ms / 10000 {
            let symbol = self.wire_symbol()?;
            for pair in rows.windows(2) {
                if trade_id(Venue::Gate, &pair[0])? == b.id
                    && trade_id(Venue::Gate, &pair[1])? == a.id
                {
                    for (p, r) in [(a, &pair[1]), (b, &pair[0])] {
                        ensure!(
                            trade(Venue::Gate, &symbol, self.contract, p.id, r)? == Some(p),
                            "Gate 补读与实时成交不一致"
                        );
                    }
                    // A pair alone may be an incomplete tail. Require
                    // surrounding public records in the independent read.
                    if rows.len() > 2 {
                        return Ok(Hint::Verify);
                    }
                }
            }
        }
        Ok(Hint::Retry)
    }
}

/// Only an independent, closed, untruncated ten-second tape can establish
/// that the apparent hole contained no missing public volume. No candle
/// price or trade outside (anchor, required] is returned to the consumer.
pub(crate) struct Check {
    feed: Feed,
    symbol: String,
    anchor: Print,
    required: Print,
    start: i64,
    previous: Option<(u64, i64)>,
    rows: Vec<Print>,
    complete: bool,
    offset: usize,
}

impl Check {
    pub(crate) fn new(feed: &Feed, anchor: Print, required: Print) -> Result<Self> {
        ensure!(
            feed.venue == Venue::Gate
                && anchor.id.checked_add(2) == Some(required.id)
                && anchor.ms / 10000 == required.ms / 10000
                && anchor.ms <= required.ms,
            "无法独立核对这个逐笔区间"
        );
        Ok(Self {
            feed: Feed {
                venue: Venue::Gate,
                base: feed.base.clone(),
                interval: 10,
                period: "10s",
                contract: feed.contract,
                historical: false,
            },
            symbol: feed.wire_symbol()?,
            anchor,
            required,
            start: anchor.ms / 10000 * 10,
            previous: None,
            rows: vec![],
            complete: false,
            offset: 0,
        })
    }
    pub(crate) fn end(&self) -> i64 {
        self.start + 10
    }
    pub(crate) fn candle(&self) -> String {
        self.feed.url(self.start, self.end())
    }
    pub(crate) fn published(&self, bytes: &[u8]) -> Result<bool> {
        Ok(!self.feed.decode(bytes, self.start, self.end())?.is_empty())
    }
    pub(crate) fn page(&self, number: usize) -> String {
        format!(
            "https://api.gateio.ws/api/v4/futures/usdt/trades?contract={}&from={}&to={}&limit={PAGE}&offset={}",
            self.symbol,
            self.start,
            self.end(),
            number * PAGE
        )
    }
    /// A second reader of the original stream may already have the full
    /// interval. Require a continuous record on both outer sides, and both
    /// exact prints from the independent, bounded REST overlap. If not,
    /// use the fully paginated REST check instead.
    pub(crate) fn observed(&mut self, prints: impl IntoIterator<Item = Print>) -> bool {
        let (lo, hi) = (self.start * 1000, self.end() * 1000);
        let mut prior: Option<Print> = None;
        let mut rows = Vec::new();
        for p in prints {
            if p.ms < lo {
                if !rows.is_empty() {
                    return false;
                }
                prior = Some(p);
                continue;
            }
            let Some(prev) = prior else {
                return false;
            };
            if p.ms < prev.ms
                || (prev.id.checked_add(1) != Some(p.id)
                    && !(prev == self.anchor && p == self.required))
            {
                return false;
            }
            if p.ms >= hi {
                if !rows.contains(&self.anchor) || !rows.contains(&self.required) {
                    return false;
                }
                self.rows = rows;
                self.complete = true;
                return true;
            }
            rows.push(p);
            prior = Some(p);
        }
        false
    }
    pub(crate) fn append(&mut self, body: &[u8]) -> Result<bool> {
        ensure!(
            !self.complete && self.offset < MAX_PAGES * PAGE,
            "Gate 逐笔核验超出分页上限"
        );
        let value: Value = serde_json::from_slice(body)?;
        let rows = trade_rows(Venue::Gate, &value)?;
        for r in rows {
            let id = trade_id(Venue::Gate, r)?;
            let us = r["create_time_us"]
                .as_i64()
                .context("Gate 核验缺少微秒时间")?;
            ensure!(
                id > 0 && (self.start * 1_000_000..self.end() * 1_000_000).contains(&us),
                "Gate 补读成交越界"
            );
            if let Some((prev, time)) = self.previous {
                ensure!(
                    us <= time
                        && (id.checked_add(1) == Some(prev)
                            || (id == self.anchor.id && prev == self.required.id)),
                    "Gate 逐笔核验存在其他跳号、重复或倒序"
                );
            }
            self.previous = Some((id, us));
            if let Some(p) = trade(Venue::Gate, &self.symbol, self.feed.contract, id, r)? {
                ensure!(p.ms == us / 1000, "Gate 补读的毫秒和微秒时间冲突");
                self.rows.push(p);
            }
        }
        self.offset += rows.len();
        self.complete = rows.len() < PAGE;
        if self.complete {
            self.rows.reverse();
        }
        Ok(self.complete)
    }

    pub(crate) fn verify(&self, candle: &[u8]) -> Result<Vec<Print>> {
        ensure!(self.complete, "Gate 逐笔核验窗口仍有未读取的分页");
        let bars = self.feed.decode(candle, self.start, self.end())?;
        ensure!(
            bars.len() == 1 && bars[0].ts == self.end(),
            "Gate 核验缺少完整收盘行情"
        );
        let i = self
            .rows
            .iter()
            .position(|p| *p == self.anchor)
            .context("Gate 核验缺少起始成交")?;
        let j = self
            .rows
            .iter()
            .position(|p| *p == self.required)
            .context("Gate 核验缺少结束成交")?;
        ensure!(i < j, "Gate 核验成交倒序");
        let bar = bars[0];
        let mut high = self.anchor.price;
        let mut low = high;
        let mut volume = 0.;
        for row in &self.rows {
            high = high.max(row.price);
            low = low.min(row.price);
            volume += row.volume;
        }
        let tolerance = (volume * 1e-10).min(self.feed.contract * 1e-5);
        ensure!(
            self.rows[0].price == bar.open
                && self.rows.last().unwrap().price == bar.close
                && high == bar.high
                && low == bar.low
                && (volume - bar.volume).abs() <= tolerance,
            "Gate 逐笔与官方 10 秒收盘的价格或成交量不一致"
        );
        Ok(self.rows[i + 1..=j].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Instrument;
    use serde_json::json;
    const T: i64 = 1_700_000_000;
    fn feed() -> Feed {
        Feed::new(
            &Instrument {
                exchange: "gate".into(),
                symbol: "ETH_USDT".into(),
                lot_size: 0.1,
                tick_size: 0.01,
                contract_size: 0.01,
            },
            60,
        )
        .unwrap()
    }
    fn print(id: u64) -> Print {
        Print {
            id,
            ms: T * 1000 + 123,
            price: 1500.,
            volume: 0.1 * 0.01,
        }
    }
    fn record(id: u64) -> Value {
        json!({"id":id,"contract":"ETH_USDT","size":"0.1","price":"1500",
            "create_time_ms":T*1000+123,"create_time_us":T*1_000_000+123400})
    }
    fn page(ids: impl IntoIterator<Item = u64>) -> Vec<u8> {
        serde_json::to_vec(&ids.into_iter().map(record).collect::<Vec<_>>()).unwrap()
    }
    fn candle(volume: f64) -> Vec<u8> {
        serde_json::to_vec(&json!([{"t":T,"o":"1500","c":"1500","l":"1500","h":"1500","v":volume}]))
            .unwrap()
    }
    #[test]
    fn the_second_page_requires_both_edges_and_a_full_volume_match() -> Result<()> {
        let f = feed();
        let (a, b) = (print(400), print(402));
        let first = page((589..=1588).rev());
        assert!(matches!(f.gate_hint(&first, a, b)?, Hint::Offset(1138)));
        let second = page((1..=588).rev().filter(|&n| n != 401));
        assert!(matches!(f.gate_hint(&second, a, b)?, Hint::Verify));
        assert!(f.recover(&second, a, Some(b)).is_err());
        for valid in [false, true] {
            let mut check = Check::new(&f, a, b)?;
            assert!(check.page(0).ends_with("offset=0"));
            assert!(!check.append(&first)?);
            assert!(check.page(1).ends_with("offset=1000"));
            assert!(check.append(&second)?);
            let verified = check.verify(&candle(if valid { 158.7 } else { 158.8 }));
            if valid {
                assert_eq!(verified?, [b]);
            } else {
                assert!(verified.is_err());
            }
        }
        let mut short = Check::new(&f, a, b)?;
        short.append(&first)?;
        assert!(short.verify(&candle(100.)).is_err());
        Ok(())
    }
    #[test]
    fn a_socket_copy_needs_outer_witnesses_matching_edges_and_exact_volume() -> Result<()> {
        let f = feed();
        let (a, b) = (print(2), print(4));
        let mut check = Check::new(&f, a, b)?;
        let before = Print {
            ms: T * 1000 - 1,
            ..print(1)
        };
        let after = Print {
            ms: T * 1000 + 10000,
            ..print(6)
        };
        assert!(!check.observed([a, b, print(5), after]));
        assert!(!check.observed([before, a, b, print(5)]));
        assert!(!check.observed([before, a, b, after]));
        assert!(!check.observed([before, a, Print { price: 100., ..b }, print(5), after]));
        assert!(check.observed([before, a, b, print(5), after]));
        assert!(check.verify(&candle(0.4)).is_err());
        assert_eq!(check.verify(&candle(0.3))?, [b]);
        Ok(())
    }

    #[test]
    fn late_trade_is_replayed_once_and_bad_evidence_stays_blocked() -> Result<()> {
        let f = feed();
        let (a, b) = (print(2), print(4));
        let mut check = Check::new(&f, a, b)?;
        assert!(check.append(&page([5, 4, 3, 2, 1]))?);
        assert_eq!(check.verify(&candle(0.5))?, [print(3), b]);
        for ids in [[5, 4, 2, 2], [6, 4, 2, 1], [4, 5, 2, 1]] {
            assert!(Check::new(&f, a, b)?.append(&page(ids)).is_err());
        }
        for field in ["create_time_us", "contract", "is_internal"] {
            let mut bad = record(3);
            bad[field] = json!(42);
            assert!(
                Check::new(&f, a, b)?
                    .append(&serde_json::to_vec(&[bad])?)
                    .is_err()
            );
        }
        let mut check = Check::new(&f, a, b)?;
        check.append(&page([5, 4, 2, 1]))?;
        let mut c: Value = serde_json::from_slice(&candle(0.4))?;
        c[0]["h"] = json!("1501");
        assert!(check.verify(&serde_json::to_vec(&c)?).is_err());
        let mut check = Check::new(&f, a, b)?;
        check.append(&page([4, 3]))?;
        assert!(check.verify(&candle(0.2)).is_err());
        assert!(
            Check::new(
                &f,
                a,
                Print {
                    ms: b.ms + 10000,
                    ..b
                }
            )
            .is_err()
        );
        assert!(Check::new(&f, a, print(5)).is_err());
        Ok(())
    }
}
