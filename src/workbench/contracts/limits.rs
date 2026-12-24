//! Contract-wide public bounds are an early rejection only. An account's
//! actual mode, tiers and configured leverage are still checked privately.
use super::{contract, details};
use crate::exchange::venue::Venue;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Limits {
    min: u16,
    max: u16,
}
fn bound(field: &Value) -> Result<u16> {
    let n = super::positive(field).context("合约杠杆范围缺失或无效")?;
    ensure!(n.fract() == 0.0 && n <= u16::MAX as f64, "合约杠杆范围无效");
    Ok(n as u16)
}

fn decode(venue: Venue, symbol: &str, data: &Value) -> Result<Option<Limits>> {
    let row = contract(venue, symbol, data)?;
    let (min, max) = match venue {
        Venue::Gate => (bound(&row["leverage_min"])?, bound(&row["leverage_max"])?),
        Venue::Bitget => {
            ensure!(
                data["code"] == "00000"
                    && row["category"] == "USDT-FUTURES"
                    && row["status"] == "online"
                    && row["quoteCoin"] == "USDT",
                "Bitget 合约类型不匹配或不可交易"
            );
            (bound(&row["minLeverage"])?, bound(&row["maxLeverage"])?)
        }
        Venue::Okx => {
            ensure!(
                data["code"] == "0"
                    && row["state"] == "live"
                    && row["ctType"] == "linear"
                    && row["instType"] == "SWAP",
                "OKX 合约类型不匹配或不可交易"
            );
            (1, bound(&row["lever"])?)
        }
        Venue::Binance => return Ok(None),
    };
    ensure!(min <= max, "交易所杠杆范围异常");
    Ok(Some(Limits { min, max }))
}

pub(crate) async fn read(venue: Venue, symbol: &str) -> Result<Option<Limits>> {
    venue.contract(symbol)?;
    // Binance's leverage brackets are specific to the account, not inferred
    // from its exchangeInfo precision fields or another venue's limits.
    if venue == Venue::Binance {
        return Ok(None);
    }
    decode(venue, symbol, &details(venue, symbol).await?)
}

fn validate(venue: Venue, symbol: &str, leverage: u16, limits: Option<Limits>) -> Result<()> {
    if let Some(Limits { min, max }) = limits {
        let name = venue.contract(symbol)?;
        ensure!(
            (min..=max).contains(&leverage),
            "{} {name} 本次为 {leverage} 倍，公开杠杆范围为 {min}–{max} 倍。请在对应账户调整本次参数并核对交易所设置，原策略未改动",
            venue.id()
        );
    }
    Ok(())
}

pub(crate) async fn check(exchange: &str, symbol: &str, leverage: u16) -> Result<()> {
    let venue = exchange.parse()?;
    validate(venue, symbol, leverage, read(venue, symbol).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_strategy_is_checked_per_venue_without_clamping() -> Result<()> {
        let symbol = "ETH_USDT";
        let bitget = json!({"code":"00000","data":[
            {"symbol":"BTCUSDT","maxLeverage":"200"},
            {"category":"USDT-FUTURES","symbol":"ETHUSDT","quoteCoin":"USDT","status":"online","minLeverage":"1","maxLeverage":"150"}
        ]});
        let limits = decode(Venue::Bitget, symbol, &bitget)?;
        let err = validate(Venue::Bitget, symbol, 200, limits)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ETHUSDT") && err.contains("150") && err.contains("200"));
        validate(Venue::Bitget, symbol, 150, limits)?;
        let gate = decode(
            Venue::Gate,
            symbol,
            &json!({"name":"ETH_USDT","leverage_min":1,"leverage_max":"200"}),
        )?;
        validate(Venue::Gate, symbol, 200, gate)?;
        let okx = decode(
            Venue::Okx,
            symbol,
            &json!({"code":"0","data":[{"instType":"SWAP","instId":"ETH-USDT-SWAP","ctType":"linear","state":"live","lever":"100"}]}),
        )?;
        assert!(validate(Venue::Okx, symbol, 101, okx).is_err());
        validate(Venue::Okx, symbol, 1, okx)?;
        for invalid in [
            Value::Null,
            json!(0),
            json!(-1),
            json!("NaN"),
            json!(100.25),
            json!("999999"),
        ] {
            let mut broken = bitget.clone();
            broken["data"][1]["maxLeverage"] = invalid;
            assert!(decode(Venue::Bitget, symbol, &broken).is_err());
        }
        assert!(decode(Venue::Bitget, "SOL_USDT", &bitget).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn no_public_ceiling_is_invented_for_account_tiers() -> Result<()> {
        assert_eq!(read(Venue::Binance, "ETH_USDT").await?, None);
        assert!(read(Venue::Binance, "BTC/USDT").await.is_err());
        Ok(())
    }
}
