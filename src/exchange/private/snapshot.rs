//! Read models are allowlists. Never persist raw replies or venue user ids.
use super::{Client, Venue, amount, single};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
pub struct Holding {
    pub symbol: String,
    pub size: f64,
    pub entry: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) margin: Option<super::MarginMode>,
    pub pnl: f64,
}
#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub checked_at: i64,
    pub equity: Option<f64>,
    pub available: f64,
    pub unrealized: f64,
    pub mode: String,
    pub positions: Vec<Holding>,
}
pub(super) fn identity(venue: Venue, uid: &Value) -> Result<String> {
    let raw = uid
        .as_str()
        .map(String::from)
        .or_else(|| uid.as_u64().map(|n| n.to_string()))
        .context("交易所没有返回账户标识")?;
    ensure!(
        !raw.trim().is_empty() && raw.len() <= 128 && raw != "0",
        "无法核验交易账户"
    );
    crate::domain::fingerprint(&(venue, raw))
}

fn account_mode(venue: Venue, c: &Value) -> &'static str {
    match venue {
        Venue::Okx if c["acctLv"] == "2" => match c["posMode"].as_str() {
            Some("net_mode") => "single",
            Some("long_short_mode") => "dual",
            _ => "view",
        },
        Venue::Binance if c["canTrade"] == true && c["multiAssetsMargin"] == false => {
            match c["dualSidePosition"].as_bool() {
                Some(false) => "single",
                Some(true) => "dual",
                _ => "view",
            }
        }
        Venue::Bitget => match c["holdMode"].as_str() {
            Some("one_way_mode") => "single",
            Some("hedge_mode") => "dual",
            _ => "view",
        },
        _ => "view",
    }
}

// Gate and Binance use signed size. OKX long/short and Bitget give
// the quantity on the specified leg, so normalize before reconciliation.
fn signed_quantity(venue: Venue, mode: &str, row: &Value, n: f64) -> Result<f64> {
    let long = n > 0.;
    match venue {
        Venue::Gate => {
            if mode == "dual" {
                ensure!(
                    row["mode"] == if long { "dual_long" } else { "dual_short" },
                    "Gate 双向持仓与数量符号不一致"
                );
            } else if mode == "single" {
                ensure!(
                    row.get("mode").is_none() || row["mode"] == "single",
                    "Gate 持仓模式变化"
                );
            }
        }
        Venue::Binance if mode != "view" => {
            let side = if mode == "single" {
                "BOTH"
            } else if long {
                "LONG"
            } else {
                "SHORT"
            };
            ensure!(row["positionSide"] == side, "币安持仓方向或模式不一致");
        }
        Venue::Okx if mode == "single" => {
            ensure!(row["posSide"] == "net", "OKX 持仓模式变化");
        }
        Venue::Okx if mode == "view" && row["posSide"] == "net" => {}
        Venue::Bitget | Venue::Okx => {
            if venue == Venue::Bitget {
                if mode != "view"
                    && let Some(hold) = row.get("holdMode")
                {
                    ensure!(
                        hold == if mode == "dual" {
                            "hedge_mode"
                        } else {
                            "one_way_mode"
                        },
                        "Bitget 持仓模式变化"
                    );
                }
                ensure!(
                    row["marginCoin"] == "USDT" && row["category"] == "USDT-FUTURES",
                    "Bitget 结算币或合约不匹配"
                );
            }
            ensure!(n > 0., "分侧持仓数量无效");
            return match row["posSide"].as_str() {
                Some("long") => Ok(n),
                Some("short") => Ok(-n),
                _ => anyhow::bail!("持仓方向缺失"),
            };
        }
        _ => {}
    }
    Ok(n)
}

// Not all position endpoints expose a margin mode. If present, verify it
// independently of the contract settings checked before each opening order.
fn holding_margin(venue: Venue, row: &Value) -> Result<Option<super::MarginMode>> {
    let field = match venue {
        Venue::Gate => "pos_margin_mode",
        Venue::Okx => "mgnMode",
        Venue::Bitget => "marginMode",
        Venue::Binance => "marginType",
    };
    if let Some(value) = row.get(field).filter(|v| !v.is_null() && *v != "") {
        return super::MarginMode::parse(value).map(Some);
    }
    if venue == Venue::Gate
        && let Some(l) = row.get("leverage").filter(|v| !v.is_null() && *v != "")
    {
        return Ok(Some(if amount(l)? == 0. {
            super::MarginMode::Crossed
        } else {
            super::MarginMode::Isolated
        }));
    }
    Ok(None)
}

pub(super) fn holdings(venue: Venue, list: &Value, mode: &str) -> Result<Vec<Holding>> {
    let rows = list.as_array().context("持仓列表不可用，未认定为空仓")?;
    ensure!(rows.len() < 500, "须核对分页持仓");
    let (key, qty, entry, pnl) = match venue {
        Venue::Gate => ("contract", "size", "entry_price", "unrealised_pnl"),
        Venue::Binance => ("symbol", "positionAmt", "entryPrice", "unRealizedProfit"),
        Venue::Okx => ("instId", "pos", "avgPx", "upl"),
        Venue::Bitget => ("symbol", "total", "avgPrice", "unrealisedPnl"),
    };
    let mut out = vec![];
    for row in rows {
        let size = amount(&row[qty])?;
        if size == 0. {
            continue;
        }
        let symbol = row[key].as_str().context("持仓合约缺失")?.to_owned();
        let size = signed_quantity(venue, mode, row, size)?;
        out.push(Holding {
            symbol,
            size,
            entry: amount(&row[entry])?,
            margin: holding_margin(venue, row)?,

            pnl: amount(&row[pnl])?,
        });
    }
    Ok(out)
}

impl Client {
    pub async fn snapshot(&self) -> Result<(String, Snapshot)> {
        let start = UtcTime::now();
        let (uid, equity, available, unrealized, mode, positions) = match self.venue {
            Venue::Gate => {
                return super::gate::read(
                    |path, query| self.get(path, query),
                    start.timestamp(),
                    &self.gate_user,
                )
                .await;
            }
            Venue::Okx => {
                let (c, b, p) = tokio::try_join!(
                    self.get("/api/v5/account/config", ""),
                    self.get("/api/v5/account/balance", "ccy=USDT"),
                    self.get("/api/v5/account/positions", "instType=SWAP")
                )?;
                let config = single(&c, "OKX 账户配置", |_| true)?;
                let row = single(
                    &single(&b, "OKX 账户余额", |_| true)?["details"],
                    "OKX USDT 资产",
                    |r| r["ccy"] == "USDT",
                )?;
                let available = ["availBal", "availEq"]
                    .iter()
                    .filter_map(|k| row.get(*k))
                    .filter(|v| !v.is_null() && *v != "")
                    .map(amount)
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .reduce(f64::min)
                    .context("无可核验的 USDT 可用余额")?;
                let mode = account_mode(self.venue, config);
                (
                    identity(self.venue, &config["uid"])?,
                    amount(&row["eq"])?,
                    available,
                    amount(&row["upl"])?,
                    mode,
                    holdings(self.venue, &p, mode)?,
                )
            }
            Venue::Binance => {
                let (b, c, d, p) = tokio::try_join!(
                    self.get("/fapi/v3/account", ""),
                    self.get("/fapi/v1/accountConfig", ""),
                    self.get("/fapi/v3/balance", ""),
                    self.get("/fapi/v3/positionRisk", "")
                )?;
                let row = single(&b["assets"], "币安合约 USDT 余额", |r| {
                    r["asset"] == "USDT"
                })?;
                let alias = single(&d, "币安 USDT 账户标识", |x| x["asset"] == "USDT")?;
                let pnl = amount(&row["unrealizedProfit"])?;
                let mode = account_mode(self.venue, &c);
                (
                    identity(self.venue, &alias["accountAlias"])?,
                    amount(&row["walletBalance"])? + pnl,
                    amount(&row["availableBalance"])?,
                    pnl,
                    mode,
                    holdings(self.venue, &p, mode)?,
                )
            }
            Venue::Bitget => {
                let (c, b, p) = tokio::try_join!(
                    self.get("/api/v3/account/settings", ""),
                    self.get("/api/v3/account/assets", ""),
                    self.get("/api/v3/position/current-position", "category=USDT-FUTURES")
                )?;
                let mode = account_mode(self.venue, &c);
                let holdings = bitget_positions(&p, &b, mode)?;
                let row = single(
                    &b["assets"],
                    "Bitget 统一账户 USDT 资产，请核对 USDT 余额和账户类型",
                    |r| r["coin"] == "USDT",
                )?;
                let equity = amount(&row["equity"])?;
                let available = if amount(&row["debt"])? == 0. {
                    equity.min(amount(&row["available"])?)
                } else {
                    0.
                };
                (
                    identity(self.venue, &c["uid"])?,
                    equity,
                    available,
                    holdings.iter().map(|p| p.pnl).sum(),
                    mode,
                    holdings,
                )
            }
        };
        ensure!(
            equity.is_finite() && unrealized.is_finite(),
            "交易所权益数值异常"
        );
        Ok((
            uid,
            Snapshot {
                checked_at: start.timestamp(),
                equity: Some(equity),
                available,
                unrealized,
                mode: mode.into(),
                positions,
            },
        ))
    }
}
use chrono::Utc as UtcTime;

pub(super) fn bitget_positions(data: &Value, balance: &Value, mode: &str) -> Result<Vec<Holding>> {
    ensure!(
        data.as_object().is_some_and(|o| o.contains_key("list"))
            && (data["cursor"].is_null() || data["cursor"] == ""),
        "Bitget 持仓响应缺失或未完成分页"
    );
    if data["list"].is_null() {
        ensure!(
            amount(&balance["positionValue"])? == 0.,
            "Bitget 未提供完整持仓"
        );
        for k in [
            "positionMargin",
            "usdtUnrealisedPnl",
            "isolatedUnrealisedPnl",
            "crossedUnrealisedPnl",
        ] {
            if let Some(v) = balance.get(k) {
                ensure!(amount(v)? == 0., "Bitget 资产信息与持仓矛盾");
            }
        }
        Ok(vec![])
    } else {
        holdings(Venue::Bitget, &data["list"], mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dual_inventory_keeps_two_directions_even_when_net_zero() -> Result<()> {
        for (v, config, rows) in [
            (
                Venue::Gate,
                json!({}),
                json!([
                {"contract":"ETH_USDT","size":"5","mode":"dual_long","entry_price":"2000","unrealised_pnl":"0"},
                {"contract":"ETH_USDT","size":"-5","mode":"dual_short","entry_price":"2001","unrealised_pnl":"1"}]),
            ),
            (
                Venue::Binance,
                json!({"dualSidePosition":true,"canTrade":true,"multiAssetsMargin":false}),
                json!([
                {"symbol":"ETHUSDT","positionAmt":"5","positionSide":"LONG","entryPrice":"2000","unRealizedProfit":"0"},
                {"symbol":"ETHUSDT","positionAmt":"-5","positionSide":"SHORT","entryPrice":"2001","unRealizedProfit":"1"}]),
            ),
            (
                Venue::Okx,
                json!({"acctLv":"2","posMode":"long_short_mode"}),
                json!([
                {"instId":"ETH-USDT-SWAP","pos":"5","posSide":"long","avgPx":"2000","upl":"0"},
                {"instId":"ETH-USDT-SWAP","pos":"5","posSide":"short","avgPx":"2001","upl":"1"}]),
            ),
            (
                Venue::Bitget,
                json!({"holdMode":"hedge_mode"}),
                json!([
                {"symbol":"ETHUSDT","category":"USDT-FUTURES","marginCoin":"USDT","holdMode":"hedge_mode","total":"5","posSide":"long","avgPrice":"2000","unrealisedPnl":"0"},
                {"symbol":"ETHUSDT","category":"USDT-FUTURES","marginCoin":"USDT","holdMode":"hedge_mode","total":"5","posSide":"short","avgPrice":"2001","unrealisedPnl":"1"}]),
            ),
        ] {
            if v != Venue::Gate {
                assert_eq!(account_mode(v, &config), "dual");
            }
            let actual = holdings(v, &rows, "dual")?;
            assert_eq!(actual.len(), 2);
            assert_eq!((actual[0].size, actual[1].size), (5., -5.));
            assert!(holdings(v, &rows, "single").is_err());
        }
        assert!(signed_quantity(Venue::Gate, "dual", &json!({"mode":"dual_long"}), -5.).is_err());
        assert!(
            signed_quantity(Venue::Binance, "dual", &json!({"positionSide":"SHORT"}), 5.).is_err()
        );
        Ok(())
    }
    #[test]
    fn unknown_inventory_is_never_flat() {
        let marker = json!({"list":null});
        assert!(
            bitget_positions(&marker, &json!({"positionValue":"0"}), "single")
                .unwrap()
                .is_empty()
        );
        for b in [
            json!({}),
            json!({"positionValue":"0","usdtUnrealisedPnl":"2"}),
            json!({"positionValue":"1e-999"}),
        ] {
            assert!(bitget_positions(&marker, &b, "single").is_err())
        }
        assert!(
            bitget_positions(&json!({"list":[],"cursor":"next"}), &json!({}), "single").is_err()
        );
        assert!(holdings(Venue::Binance, &Value::Null, "dual").is_err());
    }
}
