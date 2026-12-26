//! Spot candles for the optional price classifier. Product identifiers are
//! mapped explicitly, independently of the perpetual execution contract.
use super::{Bar, Feed, Venue, number, timestamp};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
impl Feed {
    pub(crate) fn spot_url(&self, start: i64, end: i64) -> String {
        let url = self.url(start, end);
        match self.venue {
            Venue::Gate => url.replace(
                "futures/usdt/candlesticks?contract=",
                "spot/candlesticks?currency_pair=",
            ),
            Venue::Bitget => url
                .replace("category=USDT-FUTURES", "category=SPOT")
                .replace("&type=market", ""),
            Venue::Okx => url.replace("-USDT-SWAP&", "-USDT&"),
            Venue::Binance => url.replace(
                "https://fapi.binance.com/fapi/v1/",
                "https://api.binance.com/api/v3/",
            ),
        }
    }
    pub(crate) fn spot_bars(&self, raw: &[u8], start: i64, end: i64) -> Result<Vec<Bar>> {
        if self.venue != Venue::Gate {
            return self.decode(raw, start, end);
        }
        let rows: Vec<Value> = serde_json::from_slice(raw).context("缺少现货 K 线")?;
        let mut bars = Vec::new();
        for r in rows {
            let ts = timestamp(&r[0], 1, self.interval)?;
            if ts <= start || ts > end {
                continue;
            }
            ensure!(r[7] == "true" || r[7] == true, "现货 K 线尚未收盘");
            let bar = Bar {
                ts,
                open: number(&r[5])?,
                high: number(&r[3])?,
                low: number(&r[4])?,
                close: number(&r[2])?,
                volume: number(&r[6])?,
                ..Default::default()
            };
            bar.validate(self.interval)?;
            bars.push(bar);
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
    fn model_spot_inputs_use_the_selected_venue() -> Result<()> {
        for (venue, path) in [
            ("gate", "spot/candlesticks?currency_pair=ETH_USDT"),
            ("bitget", "category=SPOT&"),
            ("binance", "api.binance.com/api/v3/"),
            ("okx", "instId=ETH-USDT&"),
        ] {
            let feed = Feed::new(
                &Instrument {
                    symbol: "ETH_USDT".into(),
                    exchange: venue.into(),
                    contract_size: 1.,
                    lot_size: 1.,
                    tick_size: 0.01,
                },
                300,
            )?;
            assert!(feed.spot_url(300, 600).contains(path));
            if venue == "gate" {
                let v = br#"[["300","200","102","105","98","100","2","true"]]"#;
                let b = feed.spot_bars(v, 300, 600)?[0];
                assert_eq!(
                    (b.ts, b.open, b.high, b.low, b.close),
                    (600, 100., 105., 98., 102.)
                );
            }
        }
        Ok(())
    }
}
