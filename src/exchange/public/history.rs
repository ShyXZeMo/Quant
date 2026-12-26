//! Bounded public trade detail for a report. Never use this display window
//! as the execution stream or an account fill. Preserve native quantities.
use super::{
    Venue, number,
    precision::{trade, trade_id, trade_rows},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::HashSet;

pub(crate) struct Window {
    venue: Venue,
    id: String,
    start: i64,
    end: i64,
}

pub(crate) struct Page {
    pub rows: Vec<(i64, f64, f64, String)>,
    pub truncated: bool,
}

impl Window {
    pub fn new(venue: Venue, symbol: &str, at: i64, radius: i64) -> Result<Self> {
        ensure!(
            (1_500_000_000..253402300000).contains(&at) && (1..=120).contains(&radius),
            "无效逐笔查询"
        );
        Ok(Self {
            venue,
            id: venue.contract(symbol)?,
            start: at - radius,
            end: at + radius,
        })
    }
    pub fn url(&self) -> String {
        let (start, end, id) = (self.start, self.end, &self.id);
        let (lo, hi) = (start * 1000, end * 1000);
        match self.venue {
            Venue::Gate => format!(
                "https://api.gateio.ws/api/v4/futures/usdt/trades?contract={id}&from={start}&to={end}&limit=1000"
            ),
            Venue::Bitget => format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={id}&startTime={lo}&endTime={}&limit=1000",
                hi - 1
            ),
            Venue::Binance => format!(
                "https://fapi.binance.com/fapi/v1/aggTrades?symbol={id}&startTime={lo}&endTime={}&limit=1000",
                hi - 1
            ),
            // OKX paginates backwards. Only `after` supports time.
            Venue::Okx => format!(
                "https://openapi.okx.com/api/v5/market/history-trades?instId={id}&type=2&after={hi}&limit=100"
            ),
        }
    }
    pub fn decode(&self, bytes: &[u8]) -> Result<Page> {
        let value: Value = serde_json::from_slice(bytes)?;
        let data = trade_rows(self.venue, &value)?;
        let (lo, hi) = (self.start * 1000, self.end * 1000);
        let mut rows = Vec::with_capacity(data.len());
        let mut seen = HashSet::new();
        let mut older = false;
        for raw in data {
            let id = trade_id(self.venue, raw)?;
            let Some(p) = trade(self.venue, &self.id, 1., id, raw)? else {
                continue;
            };
            if p.ms < lo {
                older = true;
            }
            if !(lo..hi).contains(&p.ms) {
                continue;
            }
            ensure!(seen.insert(id), "公开成交编号重复");
            let buy = match self.venue {
                Venue::Gate => number(&raw["size"])? > 0.,
                Venue::Binance => !raw["m"].as_bool().context("缺少主动方标志")?,
                Venue::Okx | Venue::Bitget => match raw["side"].as_str() {
                    Some("Buy" | "buy") => true,
                    Some("Sell" | "sell") => false,
                    _ => anyhow::bail!("成交买卖方向无效"),
                },
            };
            rows.push((p.ms, p.price, if buy { p.volume } else { -p.volume }, id));
        }
        rows.sort_unstable_by_key(|r| (r.0, r.3));
        let truncated = if self.venue == Venue::Okx {
            data.len() >= 100 && !older
        } else {
            data.len() >= 1000
        };
        let rows = rows
            .into_iter()
            .map(|(ms, p, v, id)| (ms, p, v, id.to_string()))
            .collect();
        Ok(Page { rows, truncated })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AT: i64 = 1_800_000_000;
    fn window(venue: Venue) -> Window {
        Window::new(venue, "ETH_USDT", AT, 120).unwrap()
    }

    #[test]
    fn four_public_formats_keep_the_taker_direction_and_native_units() -> Result<()> {
        let raw = [
            (
                Venue::Gate,
                "contract=ETH_USDT",
                json!([{"contract":"ETH_USDT","id":42,"size":"-0.1","price":"100","create_time_ms":1800000000.125}]),
                -0.1,
            ),
            (
                Venue::Okx,
                "instId=ETH-USDT-SWAP",
                json!({"code":"0","data":[{"instId":"ETH-USDT-SWAP","tradeId":"42","sz":"2.5","side":"buy","px":"100","ts":"1800000000125"}]}),
                2.5,
            ),
            (
                Venue::Binance,
                "aggTrades?symbol=ETHUSDT",
                json!([{"T":1800000000125_i64,"p":"100","a":42,"q":"3.2","m":true}]),
                -3.2,
            ),
            (
                Venue::Bitget,
                "symbol=ETHUSDT",
                json!({"code":"00000","data":[{"symbol":"ETHUSDT","tradeId":"42","size":"0.02","side":"Buy","price":"100","ts":"1800000000125"}]}),
                0.02,
            ),
        ];
        for (venue, key, data, qty) in raw {
            let w = window(venue);
            assert!(w.url().contains(key));
            let page = w.decode(&serde_json::to_vec(&data)?)?;
            assert!(!page.truncated);
            assert_eq!(page.rows, [(AT * 1000 + 125, 100., qty, "42".to_string())]);
            assert!(Window::new(venue, "ETH_USDT?key=x", AT, 120).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_capped_page_must_cover_the_selected_time_without_fabricating_a_trade() -> Result<()> {
        let w = window(Venue::Okx);
        let row = |id: u64, t: i64| json!({"instId":"ETH-USDT-SWAP","tradeId":id.to_string(),"ts":t.to_string(),"px":"100","sz":"2","side":"sell"});
        let mut data: Vec<_> = (0..100).rev().map(|i| row(i + 1, AT * 1000)).collect();
        let bytes = |r: &[Value]| serde_json::to_vec(&json!({"code":"0","data":r})).unwrap();
        assert!(w.decode(&bytes(&data))?.truncated);
        data[99] = row(1, w.start * 1000 - 1);
        data[0] = row(100, w.end * 1000);
        let page = w.decode(&bytes(&data))?;
        assert!(!page.truncated);
        assert_eq!(page.rows.len(), 98);
        assert_eq!(page.rows[0].3, "2");
        assert_eq!(page.rows.last().unwrap().3, "99");
        data[1]["instId"] = json!("BTC-USDT-SWAP");
        assert!(w.decode(&bytes(&data)).is_err());
        Ok(())
    }
}
