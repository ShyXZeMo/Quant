//! Public perpetual trades. Size is normalized to base currency, as in
//! Feed::decode. Order-book changes are never treated as transactions.
use super::{Feed, Venue, number};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

mod bitget;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Print {
    pub id: u64,
    pub ms: i64,
    pub price: f64,
    pub volume: f64,
}

/// Gate assigns IDs to internal transfers as well as public matches. Keep
/// their sequence evidence separate from prices, volume and execution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TradeUpdate {
    Market(Print),
    Internal { id: u64, ms: i64 },
}

impl TradeUpdate {
    pub(crate) fn market(&self) -> Option<Print> {
        match self {
            Self::Market(p) => Some(*p),
            Self::Internal { .. } => None,
        }
    }
}

impl Print {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            (1_500_000_000_000..253_402_300_799_000).contains(&self.ms)
                && self.id > 0
                && (1e-12..=1e12).contains(&self.price)
                && self.volume > 0.
                && self.volume <= 1e20,
            "逐笔成交数据无效"
        );
        Ok(())
    }
}

fn integer(v: &Value) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("逐笔标识或时间格式错误")
}

impl Feed {
    pub(crate) fn trades_socket(&self, now: i64) -> (String, Option<Value>) {
        let b = &self.base;
        let (site, request) = match self.venue {
            Venue::Gate => (
                "wss://fx-ws.gateio.ws/v4/ws/usdt",
                json!({
                    "time":now,"channel":"futures.trades","event":"subscribe","payload":[format!("{b}_USDT")]
                }),
            ),
            Venue::Binance => {
                return (
                    format!(
                        "wss://fstream.binance.com/market/ws/{}usdt@aggTrade",
                        b.to_ascii_lowercase()
                    ),
                    None,
                );
            }
            Venue::Okx => (
                "wss://ws.okx.com:8443/ws/v5/business",
                json!({
                    "op":"subscribe","args":[{"channel":"trades-all","instId":format!("{b}-USDT-SWAP")}]
                }),
            ),
            Venue::Bitget => (
                "wss://ws.bitget.com/v3/ws/public",
                json!({
                    "op":"subscribe","args":[{"instType":"usdt-futures","topic":"publicTrade","symbol":format!("{b}USDT")}]
                }),
            ),
        };
        (site.to_owned(), Some(request))
    }

    pub(crate) fn trades(&self, bytes: &[u8]) -> Result<Vec<TradeUpdate>> {
        let data: Value = serde_json::from_slice(bytes)?;
        ensure!(
            data["error"].is_null() && data["event"] != "error",
            "交易所拒绝逐笔订阅"
        );
        let b = &self.base;
        let rows: &[Value] = match self.venue {
            Venue::Gate if data["channel"] == "futures.trades" && data["event"] == "update" => {
                data["result"].as_array().context("逐笔行情缺少成交")?
            }
            Venue::Binance if data["e"] == "aggTrade" && data["s"] == format!("{b}USDT") => {
                std::slice::from_ref(&data)
            }
            Venue::Okx
                if data["arg"]["channel"] == "trades-all"
                    && data["arg"]["instId"] == format!("{b}-USDT-SWAP")
                    && data["event"].is_null() =>
            {
                data["data"].as_array().context("逐笔行情缺少成交")?
            }
            Venue::Bitget
                if data["arg"]["topic"] == "publicTrade"
                    && data["arg"]["symbol"] == format!("{b}USDT")
                    && data["arg"]["instType"] == "usdt-futures"
                    && data["action"] == "update" =>
            {
                data["data"].as_array().context("逐笔行情缺少成交")?
            }
            _ => return Ok(vec![]),
        };
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let (id, t, p, v, unit) = match self.venue {
                Venue::Gate => {
                    ensure!(r["contract"] == format!("{b}_USDT"), "逐笔合约不一致");
                    ensure!(
                        r["is_internal"].is_null() || r["is_internal"].is_boolean(),
                        "Gate 成交类型无效"
                    );
                    ("id", "create_time_ms", "price", "size", self.contract)
                }
                Venue::Binance => ("a", "T", "p", "q", 1.),
                Venue::Okx => {
                    ensure!(r["instId"] == format!("{b}-USDT-SWAP"), "逐笔合约不一致");
                    ("tradeId", "ts", "px", "sz", self.contract)
                }
                Venue::Bitget => ("i", "T", "p", "v", 1.),
            };
            let id = integer(&r[id])?;
            let ms = i64::try_from(integer(&r[t])?)?;
            if self.venue == Venue::Gate && r["is_internal"] == true {
                ensure!(
                    id > 0 && (1_500_000_000_000..253_402_300_799_000).contains(&ms),
                    "Gate 内部成交编号或时间无效"
                );
                out.push(TradeUpdate::Internal { id, ms });
                continue;
            }
            let price = number(&r[p])?;
            let size = number(&r[v])?;
            ensure!(self.venue == Venue::Gate || size > 0., "成交数量无效");
            let volume = size.abs() * unit;
            let trade = Print {
                id,
                ms,
                price,
                volume,
            };
            trade.validate()?;
            out.push(TradeUpdate::Market(trade));
        }
        out.sort_unstable_by_key(|row| match *row {
            TradeUpdate::Market(p) => (p.ms, p.id),
            TradeUpdate::Internal { id, ms } => (ms, id),
        });
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::tape::Source;

    #[tokio::test]
    async fn four_venues_preserve_time_size_and_contract() -> Result<()> {
        let cases = [
            (
                "gate",
                json!({"channel":"futures.trades","event":"update","result":[{"contract":"ETH_USDT","size":"-2","price":"3111.2","create_time_ms":1760000000123_i64,"id":9}]}),
            ),
            (
                "binance",
                json!({"e":"aggTrade","s":"ETHUSDT","a":9,"p":"3111.2","q":"2","T":1760000000123_i64}),
            ),
            (
                "okx",
                json!({"arg":{"channel":"trades-all","instId":"ETH-USDT-SWAP"},"data":[{"instId":"ETH-USDT-SWAP","tradeId":"9","px":"3111.2","sz":"2","ts":"1760000000123"}]}),
            ),
            (
                "bitget",
                json!({"arg":{"instType":"usdt-futures","symbol":"ETHUSDT","topic":"publicTrade"},"action":"update","data":[{"i":"9","T":"1760000000123","p":"3111.2","v":"2"}]}),
            ),
        ];
        for (venue, data) in cases {
            let mut inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
            inst.exchange = venue.to_owned();
            inst.contract_size = 0.01;
            let f = Feed::new(&inst, 60)?;
            let payload = data.to_string();
            let ticks = f.trades(payload.as_bytes())?;
            assert_eq!(ticks.len(), 1);
            let t = ticks[0].market().unwrap();
            assert_eq!((t.id, t.ms, t.price), (9, 1760000000123, 3111.2));
            assert_eq!(
                t.volume,
                if matches!(venue, "gate" | "okx") {
                    0.02
                } else {
                    2.
                }
            );
            assert!(
                f.trades(payload.replace("ETH", "BTC").as_bytes())
                    .unwrap_or_default()
                    .is_empty()
            );
            assert!(
                f.trades(payload.replace("3111.2", "NaN").as_bytes())
                    .is_err()
            );
            assert!(f.trades(b"{\"event\":\"subscribe\"}")?.is_empty());
        }
        Ok(())
    }
}
