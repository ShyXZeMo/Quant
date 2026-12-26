//! Display-only native candlesticks. These messages may change until the
//! candle closes. No strategy, ledger, or research cache consumes this feed.
use super::{Feed, Venue, number, timestamp};
use crate::domain::Bar;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl Feed {
    pub(crate) fn socket(&self, now: i64) -> (String, Option<Value>) {
        let (b, p) = (&self.base, self.period);
        let (url, sub) = match self.venue {
            Venue::Gate => (
                "wss://fx-ws.gateio.ws/v4/ws/usdt",
                json!({
                "time":now,"channel":"futures.candlesticks","event":"subscribe",
                "payload":[p,format!("{b}_USDT")]}),
            ),
            Venue::Binance => {
                return (
                    format!(
                        "wss://fstream.binance.com/market/ws/{}usdt@kline_{p}",
                        b.to_lowercase()
                    ),
                    None,
                );
            }
            Venue::Okx => (
                "wss://ws.okx.com/ws/v5/business",
                json!({"op":"subscribe","args":[
                {"channel":format!("candle{p}"),"instId":format!("{b}-USDT-SWAP")}]}),
            ),
            Venue::Bitget => (
                "wss://ws.bitget.com/v3/ws/public",
                json!({"op":"subscribe","args":[
                {"instType":"usdt-futures","topic":"kline","symbol":format!("{b}USDT"),"interval":p}]}),
            ),
        };
        (url.to_owned(), Some(sub))
    }

    pub(crate) fn tail_url(&self) -> String {
        let (b, p) = (&self.base, self.period);
        match self.venue {
            Venue::Gate => format!(
                "https://api.gateio.ws/api/v4/futures/usdt/candlesticks?contract={b}_USDT&interval={p}&limit=3"
            ),
            Venue::Binance => format!(
                "https://fapi.binance.com/fapi/v1/klines?symbol={b}USDT&interval={p}&limit=3"
            ),
            Venue::Okx => format!(
                "https://openapi.okx.com/api/v5/market/candles?instId={b}-USDT-SWAP&bar={p}&limit=3"
            ),
            Venue::Bitget => format!(
                "https://api.bitget.com/api/v3/market/candles?category=USDT-FUTURES&symbol={b}USDT&interval={p}&type=market&limit=3"
            ),
        }
    }
    pub(crate) fn display_tail(&self, body: &[u8], at: i64) -> Result<Option<Bar>> {
        let w = i64::from(self.interval);
        let start = at / w * w;
        Ok(self.decode_rows(body, start, start + w, true)?.pop())
    }

    pub(crate) fn socket_bar(&self, bytes: &[u8], now: i64) -> Result<Option<Bar>> {
        let msg: Value = serde_json::from_slice(bytes)?;
        ensure!(
            msg["error"].is_null() && msg["event"] != "error",
            "行情订阅暂不可用"
        );
        let (b, p, w) = (&self.base, self.period, self.interval);
        let bar = match self.venue {
            Venue::Gate => {
                if msg["event"] != "update" || msg["channel"] != "futures.candlesticks" {
                    return Ok(None);
                }
                let Some(data) = msg["result"].as_array() else {
                    return Ok(None);
                };
                let name = format!("{p}_{b}_USDT");
                let Some(r) = data.iter().rev().find(|r| r["n"] == name) else {
                    return Ok(None);
                };
                Bar {
                    ts: timestamp(&r["t"], 1, w)?,
                    open: number(&r["o"])?,
                    high: number(&r["h"])?,
                    low: number(&r["l"])?,
                    close: number(&r["c"])?,
                    volume: number(&r["v"])? * self.contract,
                    ..Default::default()
                }
            }
            Venue::Binance => {
                let k = &msg["k"];
                if msg["e"] != "kline" || k["s"] != format!("{b}USDT") || k["i"] != p {
                    return Ok(None);
                }
                let ts = timestamp(&k["t"], 1000, w)?;
                ensure!(k["T"] == ts * 1000 - 1, "合约周期不一致");
                Bar {
                    ts,
                    open: number(&k["o"])?,
                    high: number(&k["h"])?,
                    low: number(&k["l"])?,
                    close: number(&k["c"])?,
                    volume: number(&k["v"])?,
                    ..Default::default()
                }
            }
            Venue::Okx => {
                let a = &msg["arg"];
                if a["channel"] != format!("candle{p}") || a["instId"] != format!("{b}-USDT-SWAP") {
                    return Ok(None);
                }
                let Some(r) = msg["data"].as_array().and_then(|v| v.first()) else {
                    return Ok(None);
                };
                ensure!(r[8] == "0" || r[8] == "1", "缺少 K 线确认状态");
                Bar {
                    ts: timestamp(&r[0], 1000, w)?,
                    open: number(&r[1])?,
                    high: number(&r[2])?,
                    low: number(&r[3])?,
                    close: number(&r[4])?,
                    volume: number(&r[6])?,
                    ..Default::default()
                }
            }
            Venue::Bitget => {
                let a = &msg["arg"];
                if a["topic"] != "kline"
                    || a["instType"] != "usdt-futures"
                    || a["symbol"] != format!("{b}USDT")
                    || a["interval"] != p
                {
                    return Ok(None);
                }
                let Some(r) = msg["data"].as_array().and_then(|v| v.last()) else {
                    return Ok(None);
                };
                Bar {
                    ts: timestamp(&r["start"], 1000, w)?,
                    open: number(&r["open"])?,
                    high: number(&r["high"])?,
                    low: number(&r["low"])?,
                    close: number(&r["close"])?,
                    volume: number(&r["volume"])?,
                    ..Default::default()
                }
            }
        };
        bar.validate(w)?;
        // Reject old snapshots and dates from the future, even on reconnect.
        Ok((bar.ts == (now / i64::from(w) + 1) * i64::from(w)).then_some(bar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::tape::Source;
    const T: i64 = 1_800_000_000;
    #[tokio::test]
    async fn socket_candles_must_match_symbol_step_and_current_window() -> Result<()> {
        let cases = [
            (
                "gate",
                json!({"event":"update","channel":"futures.candlesticks","result":[
                {"t":T,"n":"1m_ETH_USDT","o":"21","c":"22","l":"20","h":"23","v":"100"}]}),
            ),
            (
                "okx",
                json!({"arg":{"instId":"ETH-USDT-SWAP","channel":"candle1m"},
                "data":[[T*1000,"21","23","20","22","10","1","22","0"]]}),
            ),
            (
                "binance",
                json!({"e":"kline","k":{"s":"ETHUSDT","i":"1m","t":T*1000,
                "T":(T+60)*1000-1,"o":"21","c":"22","l":"20","h":"23","v":"1","x":false}}),
            ),
            (
                "bitget",
                json!({"arg":{"instType":"usdt-futures","topic":"kline","symbol":"ETHUSDT","interval":"1m"},
                "data":[{"start":T*1000,"open":"21","close":"22","low":"20","high":"23","volume":"1"}]}),
            ),
        ];
        for (venue, msg) in cases {
            let inst = Source::Sample.instrument(venue, "ETH_USDT").await?;
            let feed = Feed::new(&inst, 60)?;
            let bytes = serde_json::to_vec(&msg)?;
            let candle = feed.socket_bar(&bytes, T + 12)?.unwrap();
            assert_eq!((candle.ts, candle.close, candle.volume), (T + 60, 22., 1.));
            assert!(feed.socket_bar(&bytes, T + 60)?.is_none());
            assert!(feed.socket_bar(&bytes, T - 1)?.is_none());
            assert!(Feed::new(&inst, 300)?.socket_bar(&bytes, T + 12)?.is_none());
            let wrong = Source::Sample.instrument(venue, "BTC_USDT").await?;
            assert!(Feed::new(&wrong, 60)?.socket_bar(&bytes, T + 12)?.is_none());
            assert!(
                feed.socket_bar(
                    msg.to_string().replace("\"23\"", "\"19\"").as_bytes(),
                    T + 5
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn unconfirmed_rest_candles_are_display_only() -> Result<()> {
        let inst = Source::Sample.instrument("okx", "ETH_USDT").await?;
        let feed = Feed::new(&inst, 60)?;
        let bytes =
            serde_json::to_vec(&json!({"code":"0","data":[[T*1000,21,23,20,22,10,1,22,"0"]]}))?;
        assert!(feed.decode(&bytes, T, T + 60)?.is_empty());
        assert_eq!(feed.display_tail(&bytes, T + 1)?.unwrap().close, 22.);
        assert!(feed.display_tail(&bytes, T + 61)?.is_none());
        Ok(())
    }
}
