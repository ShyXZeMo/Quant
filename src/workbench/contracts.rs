//! Trading increments come from the selected contract, never from the chart's
//! decimal display precision. No estimates are substituted for missing fields.
pub(crate) mod limits;
use super::quotes::{self, fetch};
use crate::{domain::Instrument, exchange::venue::Venue};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

fn positive(v: &Value) -> Result<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n > 0.)
        .context("合约步长无效")
}
pub async fn instrument(venue: Venue, symbol: &str) -> Result<Instrument> {
    decode(venue, symbol, &details(venue, symbol).await?)
}

async fn details(venue: Venue, symbol: &str) -> Result<Value> {
    Box::pin(super::feeds::contract(
        venue,
        symbol,
        Box::pin(native_details(venue, symbol)),
    ))
    .await
}

async fn native_details(venue: Venue, symbol: &str) -> Result<Value> {
    let name = venue.contract(symbol)?;
    let url = match venue {
        Venue::Gate => return quotes::gate_contract(symbol).await,
        Venue::Bitget => format!(
            "https://api.bitget.com/api/v3/market/instruments?category=USDT-FUTURES&symbol={name}"
        ),
        Venue::Okx => {
            format!("https://openapi.okx.com/api/v5/public/instruments?instType=SWAP&instId={name}")
        }
        Venue::Binance => "https://fapi.binance.com/fapi/v1/exchangeInfo".to_owned(),
    };
    let body = fetch(url, 300).await?;
    Ok(serde_json::from_slice(&body)?)
}

fn contract<'a>(venue: Venue, symbol: &str, data: &'a Value) -> Result<&'a Value> {
    let name = venue.contract(symbol)?;
    let (group, key) = match venue {
        Venue::Gate => {
            ensure!(data["name"] == name, "合约参数响应不一致");
            return Ok(data);
        }
        Venue::Okx => ("data", "instId"),
        Venue::Bitget => ("data", "symbol"),
        Venue::Binance => ("symbols", "symbol"),
    };
    data[group]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r[key] == name))
        .context("未找到该平台的 USDT 永续合约")
}

pub(super) fn decode(venue: Venue, symbol: &str, data: &Value) -> Result<Instrument> {
    let r = contract(venue, symbol, data)?;
    let (tick_size, lot_size, contract_size) = match venue {
        Venue::Gate => return quotes::instrument(data),
        Venue::Bitget => {
            ensure!(
                data["code"] == "00000" && r["status"] == "online" && r["quoteCoin"] == "USDT",
                "Bitget 合约不可交易"
            );
            (
                positive(&r["priceMultiplier"])?,
                positive(&r["quantityMultiplier"])?,
                1.,
            )
        }
        Venue::Okx => {
            ensure!(
                data["code"] == "0"
                    && r["state"] == "live"
                    && r["ctType"] == "linear"
                    && r["ctValCcy"] == symbol.trim_end_matches("_USDT"),
                "OKX 合约类型或币种不匹配"
            );
            (
                positive(&r["tickSz"])?,
                positive(&r["lotSz"])?,
                positive(&r["ctVal"])?,
            )
        }
        Venue::Binance => {
            ensure!(
                r["status"] == "TRADING" && r["contractType"] == "PERPETUAL",
                "币安合约不可交易"
            );
            let field = |filter: &str, k: &str| -> Result<f64> {
                let f = r["filters"]
                    .as_array()
                    .and_then(|v| v.iter().find(|f| f["filterType"] == filter))
                    .context("缺少合约参数")?;
                positive(&f[k])
            };
            (
                field("PRICE_FILTER", "tickSize")?,
                field("LOT_SIZE", "stepSize")?,
                1.,
            )
        }
    };
    let instrument = Instrument {
        exchange: venue.id().into(),
        symbol: symbol.into(),
        tick_size,
        lot_size,
        contract_size,
    };
    instrument.validate()?;
    Ok(instrument)
}
// Contract creation is in seconds at Gate and milliseconds elsewhere.
// Never reuse another exchange's listing time for the selected instrument.
fn listed(venue: Venue, row: &Value) -> Option<i64> {
    let (key, scale) = match venue {
        Venue::Gate => ("create_time", 1.),
        Venue::Bitget => ("launchTime", 1000.),
        Venue::Okx => ("listTime", 1000.),
        Venue::Binance => ("onboardDate", 1000.),
    };
    let timestamp = positive(&row[key]).ok()? / scale;
    (1_514_764_800.0..253_402_300_800.0)
        .contains(&timestamp)
        .then_some(timestamp.ceil() as i64)
}

pub(super) async fn listed_at(venue: Venue, symbol: &str, discover: bool) -> Result<Option<i64>> {
    let data = quotes::historical_page(|| details(venue, symbol)).await?;
    let row = contract(venue, symbol, &data)?;
    let known = listed(venue, row);
    if known.is_some() || !discover {
        return Ok(known);
    }
    // Older Bitget contracts can have launchTime=0. Query read-only history
    // in bounded windows. Empty responses move the lower bound, errors don't.
    if venue == Venue::Bitget {
        return bitget_first(&venue.contract(symbol)?).await.map(Some);
    }
    anyhow::bail!("平台未返回 {symbol} 的上市时间，请手动指定回测起点")
}

async fn bitget_first(symbol: &str) -> Result<i64> {
    let mut start = 1_514_764_800 / 86400;
    let now = chrono::Utc::now().timestamp() / 60 * 60;
    let mut end = now / 86400;
    let window = async |interval: &str, start: i64, end: i64| -> Result<Option<i64>> {
        let url = format!(
            "https://api.bitget.com/api/v3/market/history-candles?category=USDT-FUTURES&symbol={symbol}&interval={interval}&startTime={}&endTime={}&limit=100",
            start * 1000,
            end * 1000
        );
        let body = quotes::historical_page(|| fetch(url.clone(), 86400)).await?;
        let reply: Value = serde_json::from_slice(&body)?;
        ensure!(reply["code"] == "00000", "读取 Bitget 合约最早行情失败");
        let rows = reply["data"].as_array().context("缺少 Bitget 历史序列")?;
        let mut first = None;
        for row in rows {
            let at = (positive(&row[0])? as i64) / 1000;
            if (start..end).contains(&at) {
                first = Some(first.map_or(at, |prior: i64| prior.min(at)));
            }
        }
        Ok(first)
    };
    // At most 12 daily probes for a decade of data, then one minute page.
    while start < end {
        let mid = (start + end) / 2;
        if window("1H", mid * 86400, (mid + 1) * 86400)
            .await?
            .is_some()
        {
            end = mid;
        } else {
            start = mid + 1;
        }
    }
    let hour = window("1H", start * 86400, ((start + 1) * 86400).min(now))
        .await?
        .context("缺少可用的 Bitget 合约小时行情")?;
    window("1m", hour, hour + 3600)
        .await?
        .context("缺少可用的 Bitget 合约分钟行情")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn listing_units_do_not_assume_zero_means_epoch() {
        let seconds = 1_574_208_000;
        for (v, row) in [
            (Venue::Gate, json!({"create_time":1574208000})),
            (Venue::Bitget, json!({"launchTime":"1574208000000"})),
            (Venue::Okx, json!({"listTime":"1574208000000"})),
            (Venue::Binance, json!({"onboardDate":1574208000000i64})),
        ] {
            assert_eq!(listed(v, &row), Some(seconds));
        }
        assert_eq!(listed(Venue::Bitget, &json!({"launchTime":"0"})), None);
    }
    #[test]
    fn contract_units_and_price_steps_are_distinct() -> Result<()> {
        let cases = [
            (
                Venue::Bitget,
                json!({"code":"00000","data":[{"symbol":"ETHUSDT","quoteCoin":"USDT","status":"online","quantityMultiplier":"0.01","priceMultiplier":"0.1"}]}),
                0.01,
            ),
            (
                Venue::Okx,
                json!({"code":"0","data":[{"instId":"ETH-USDT-SWAP","ctValCcy":"ETH","ctType":"linear","state":"live","tickSz":"0.1","lotSz":"0.01","ctVal":"0.1"}]}),
                0.001,
            ),
            (
                Venue::Binance,
                json!({"symbols":[{"symbol":"ETHUSDT","status":"TRADING","contractType":"PERPETUAL","filters":[{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.1"}]}]}),
                0.001,
            ),
        ];
        for (venue, body, unit) in cases {
            let inst = decode(venue, "ETH_USDT", &body)?;
            assert!((inst.units() - unit).abs() < 1e-12);
            assert_eq!(inst.tick_size, 0.1);
            assert!(decode(venue, "BTC_USDT", &body).is_err());
        }
        Ok(())
    }
}
