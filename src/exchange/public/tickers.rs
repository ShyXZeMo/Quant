//! Unauthenticated market selector and price snapshots. Execution still
//! validates the chosen instrument separately against its trading rules.
use super::{Venue, number};
use crate::exchange::venue::symbol_ok;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn url(venue: Venue) -> &'static str {
    match venue {
        Venue::Gate => "https://api.gateio.ws/api/v4/futures/usdt/tickers",
        Venue::Bitget => "https://api.bitget.com/api/v3/market/tickers?category=USDT-FUTURES",
        Venue::Okx => "https://openapi.okx.com/api/v5/market/tickers?instType=SWAP",
        Venue::Binance => "https://fapi.binance.com/fapi/v2/ticker/price",
    }
}

fn ticker(venue: Venue, row: &Value) -> Option<(String, f64)> {
    let (field, suffix, price) = match venue {
        Venue::Gate => ("contract", "_USDT", "last"),
        Venue::Okx if row["instType"] == "SWAP" => ("instId", "-USDT-SWAP", "last"),
        Venue::Bitget if row["category"] == "USDT-FUTURES" => ("symbol", "USDT", "lastPrice"),
        Venue::Binance => ("symbol", "USDT", "price"),
        _ => return None,
    };
    let base = row[field].as_str()?.strip_suffix(suffix)?;
    let symbol = format!("{base}_USDT");
    let value = number(&row[price]).ok()?;
    (symbol_ok(&symbol) && value > 0.).then_some((symbol, value))
}

pub(crate) fn decode(venue: Venue, body: &[u8]) -> Result<BTreeMap<String, f64>> {
    let result: Value = serde_json::from_slice(body)?;
    let rows = match venue {
        Venue::Gate | Venue::Binance => &result,
        Venue::Bitget | Venue::Okx => {
            ensure!(
                result["code"] == if venue == Venue::Bitget { "00000" } else { "0" },
                "交易所未返回公开报价"
            );
            &result["data"]
        }
    }
    .as_array()
    .context("平台缺少公开合约列表")?;
    let prices: BTreeMap<_, _> = rows.iter().filter_map(|row| ticker(venue, row)).collect();
    ensure!(!prices.is_empty(), "平台暂无可用的 USDT 永续报价");
    Ok(prices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn public_catalog_accepts_only_the_requested_perpetual_family() -> Result<()> {
        let rows = [
            (
                Venue::Gate,
                json!([{"contract":"XRP_USDT","last":"2"},{"contract":"XRP_BTC","last":"1"}]),
            ),
            (
                Venue::Bitget,
                json!({"code":"00000","data":[{"category":"USDT-FUTURES","symbol":"XRPUSDT","lastPrice":"2"},{"category":"SPOT","symbol":"BTCUSDT","lastPrice":"1"}]}),
            ),
            (
                Venue::Okx,
                json!({"code":"0","data":[{"instType":"SWAP","instId":"XRP-USDT-SWAP","last":"2"},{"instType":"SWAP","instId":"BTC-USD-SWAP","last":"1"},{"instType":"SPOT","instId":"BTC-USDT-SWAP","last":"1"}]}),
            ),
            (
                Venue::Binance,
                json!([{"symbol":"XRPUSDT","price":"2"},{"symbol":"BTCUSDT_261224","price":"1"},{"symbol":"BTCUSDC","price":"1"},{"symbol":"LTCUSDT","price":"0"}]),
            ),
        ];
        for (venue, raw) in rows {
            assert_eq!(
                decode(venue, &serde_json::to_vec(&raw)?)?,
                BTreeMap::from([("XRP_USDT".into(), 2.)])
            );
            assert!(decode(venue, br#"{"code":"500","data":[]}"#).is_err());
        }
        Ok(())
    }
}
