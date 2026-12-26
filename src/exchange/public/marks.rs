//! Mark-price klines have different publication flags from ordinary trades.
//! Binance and Bitget retain their kline shape, OKX omits volume columns.
use super::{Bar, Feed, Venue, number, timestamp};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

impl Feed {
    pub(crate) fn mark_limit(&self) -> i64 {
        if self.venue == Venue::Okx {
            100
        } else {
            self.page_size()
        }
    }
    pub(crate) fn mark_url(&self, start: i64, end: i64) -> String {
        let url = self.url(start, end);
        match self.venue {
            Venue::Gate => url.replace("?contract=", "?contract=mark_"),
            Venue::Binance => url.replace("/klines?", "/markPriceKlines?"),
            Venue::Bitget => url.replace("type=market", "type=mark"),
            Venue::Okx => url
                .replace("/history-candles?", "/history-mark-price-candles?")
                .replace("limit=300", "limit=100"),
        }
    }
    pub(crate) fn decode_marks(&self, body: &[u8], start: i64, end: i64) -> Result<Vec<Bar>> {
        if self.venue != Venue::Okx {
            let bars = self.decode(body, start, end)?;
            // A mistyped/unsupported Bitget price type can silently return
            // trade candles. A mark series has no traded base volume.
            if self.venue == Venue::Bitget {
                ensure!(
                    bars.iter().all(|b| b.volume == 0.),
                    "Bitget 标记价格返回了成交行情"
                );
            }
            return Ok(bars);
        }
        let v: Value = serde_json::from_slice(body)?;
        ensure!(v["code"] == "0", "OKX 标记价格未就绪");
        let mut bars = vec![];
        for row in v["data"].as_array().context("缺少标记价格")? {
            if row[5] == "0" {
                continue;
            }
            ensure!(row[5] == "1", "标记价格缺少确认状态");
            let ts = timestamp(&row[0], 1000, self.interval)?;
            if start < ts && ts <= end {
                let b = Bar {
                    ts,
                    open: number(&row[1])?,
                    high: number(&row[2])?,
                    low: number(&row[3])?,
                    close: number(&row[4])?,
                    ..Default::default()
                };
                b.validate(self.interval)?;
                bars.push(b);
            }
        }
        bars.sort_by_key(|b| b.ts);
        Ok(bars)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Instrument;
    #[test]
    fn bitget_recent_close_requires_rollover_but_does_not_consume_a_future_price() -> Result<()> {
        let inst = Instrument {
            exchange: "bitget".into(),
            symbol: "ETH_USDT".into(),
            lot_size: 1.,
            contract_size: 1.,
            tick_size: 0.01,
        };
        let feed = Feed::new(&inst, 60)?;
        let mut v = serde_json::json!({"code":"00000","requestTime":120500,
            "data":[["60000","100","101","99","100","3","300"]]});
        assert!(feed.decode(&serde_json::to_vec(&v)?, 60, 120)?.is_empty());
        v["data"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(["120000"]));
        let bars = feed.decode(&serde_json::to_vec(&v)?, 60, 120)?;
        assert_eq!(bars.len(), 1);
        assert_eq!((bars[0].ts, bars[0].close, bars[0].volume), (120, 100., 3.));
        v["data"].as_array_mut().unwrap().pop();
        v["requestTime"] = serde_json::json!(240000);
        assert_eq!(feed.decode(&serde_json::to_vec(&v)?, 60, 120)?, bars);
        Ok(())
    }
    #[test]
    fn marks_stay_on_venue_and_require_confirmation() -> Result<()> {
        for (venue, path) in [
            ("gate", "contract=mark_ETH_USDT"),
            ("bitget", "type=mark&"),
            ("binance", "markPriceKlines?"),
            ("okx", "history-mark-price-candles?"),
        ] {
            let feed = Feed::new(
                &Instrument {
                    symbol: "ETH_USDT".into(),
                    exchange: venue.into(),
                    contract_size: 1.,
                    lot_size: 1.,
                    tick_size: 0.01,
                },
                60,
            )?;
            assert!(feed.mark_url(60, 180).contains(path));
            if venue == "bitget" {
                let trade =
                    br#"{"code":"00000","data":[["60000","100","101","99","100","3","300"]]}"#;
                let mark = br#"{"code":"00000","data":[["60000","100","101","99","100","0","0"]]}"#;
                assert_eq!(feed.decode(trade, 60, 120)?[0].volume, 3.);
                assert!(feed.decode_marks(trade, 60, 120).is_err());
                assert_eq!(feed.decode_marks(mark, 60, 120)?[0].close, 100.);
            }
            if venue == "okx" {
                let v=br#"{"code":"0","data":[["120000","1","2","1","2","0"],["60000","1","2","1","2","1"]]}"#;
                let rows = feed.decode_marks(v, 60, 180)?;
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].ts, 120);
                assert_eq!(rows[0].close, 2.);
            }
        }
        Ok(())
    }
}
