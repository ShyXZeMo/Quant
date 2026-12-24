//! Only read account settings. Mismatches require an explicit change at the
//! venue. Starting a strategy must never silently reconfigure an account.
use super::{Client, PositionMode, Venue, amount, single};
use crate::domain::Side;
use anyhow::{Result, ensure};
use serde_json::Value;

fn empty(v: &Value) -> Result<()> {
    ensure!(
        v.as_array().is_some_and(Vec::is_empty),
        "发现未结委托或无法核验挂单列表"
    );
    Ok(())
}
fn gate_leverage(row: &Value) -> Result<f64> {
    let lev = amount(&row["leverage"])?;
    if lev == 0. {
        amount(&row["cross_leverage_limit"])
    } else {
        Ok(lev)
    }
}

fn check_leverage(
    venue: Venue,
    name: &str,
    mode: PositionMode,
    leverage: u16,
    data: &Value,
) -> Result<()> {
    let check = |actual: f64| -> Result<()> {
        ensure!(
            actual == f64::from(leverage),
            "交易所杠杆为 {actual} 倍，和策略参数的 {leverage} 倍不一致"
        );
        Ok(())
    };
    match venue {
        Venue::Gate if mode == PositionMode::Dual => {
            ensure!(
                data.as_array().is_some_and(|rows| rows.len() == 2),
                "Gate 双向持仓设置不完整"
            );
            for label in ["dual_long", "dual_short"] {
                let row = single(data, &format!("Gate {name} {label} 持仓配置"), |r| {
                    r["contract"] == name && r["mode"] == label
                })?;
                check(gate_leverage(row)?)?;
            }
        }
        Venue::Gate => {
            ensure!(
                data["contract"] == name && data["mode"] == "single",
                "Gate 合约或持仓模式不符"
            );
            check(gate_leverage(data)?)?;
        }
        Venue::Bitget => {
            ensure!(
                data["holdMode"]
                    == if mode == PositionMode::Dual {
                        "hedge_mode"
                    } else {
                        "one_way_mode"
                    },
                "Bitget 持仓模式变化"
            );
            let configs = &data["symbolConfigList"];
            let contract = |r: &Value| r["category"] == "USDT-FUTURES" && r["symbol"] == name;
            let label = format!("Bitget {name} USDT 永续配置");
            let row = single(configs, &label, contract).map_err(|e| {
                anyhow::anyhow!("{e}。请在 Bitget 统一账户核对该合约的逐仓设置和 {leverage} 倍杠杆")
            })?;
            match row["marginMode"].as_str() {
                Some("isolated") => {}
                Some("crossed" | "cross") => anyhow::bail!(
                    "Bitget {name} 当前为全仓，本策略要求逐仓 {leverage} 倍。未更改交易所设置"
                ),
                _ => anyhow::bail!("Bitget {name} 保证金模式无法核验"),
            }
            let verify = |v: &Value| -> Result<()> {
                let actual = amount(v).map_err(|_| {
                    anyhow::anyhow!("Bitget {name} 未返回可识别的杠杆，请核对逐仓杠杆")
                })?;
                ensure!(
                    actual == f64::from(leverage),
                    "Bitget {name} 逐仓杠杆为 {actual} 倍，策略要求 {leverage} 倍"
                );
                Ok(())
            };
            match row["leverage"].as_array() {
                Some(values) => {
                    ensure!(
                        values.len() == 1 || (mode == PositionMode::Dual && values.len() == 2),
                        "Bitget {name} 杠杆设置不完整"
                    );
                    for value in values {
                        verify(value)?;
                    }
                }
                None => verify(&row["leverage"])?,
            }
        }
        Venue::Binance => {
            let row = single(data, &format!("币安 {name} 合约配置"), |r| {
                r["symbol"] == name
            })?;
            ensure!(
                row["marginType"] == "ISOLATED"
                    && (row["isAutoAddMargin"] == "false" || row["isAutoAddMargin"] == false),
                "币安要求逐仓并关闭自动追加保证金"
            );
            check(amount(&row["leverage"])?)?;
        }
        Venue::Okx => {
            for side in Side::BOTH {
                let row = single(
                    data,
                    &format!("OKX {name} {} 逐仓杠杆", mode.pos_side(side)),
                    |r| {
                        r["instId"] == name
                            && r["mgnMode"] == "isolated"
                            && r["posSide"] == mode.pos_side(side)
                    },
                )?;
                check(amount(&row["lever"])?)?;
                if mode == PositionMode::Single {
                    break;
                }
            }
        }
    }
    Ok(())
}

impl Client {
    pub(crate) async fn verify_flat_orders(&self) -> Result<()> {
        self.verify_no_ordinary_orders().await?;
        empty(&self.pending_stops().await?)
    }
    pub(crate) async fn verify_no_ordinary_orders(&self) -> Result<()> {
        match self.venue {
            Venue::Gate => empty(
                &self
                    .get("/api/v4/futures/usdt/orders", "status=open")
                    .await?,
            ),
            Venue::Binance => empty(&self.get("/fapi/v1/openOrders", "").await?),
            Venue::Bitget => empty(
                &self
                    .get(
                        "/api/v3/trade/unfilled-orders",
                        "category=USDT-FUTURES&limit=100",
                    )
                    .await?["list"],
            ),
            Venue::Okx => {
                empty(
                    &self
                        .get("/api/v5/trade/orders-pending", "instType=SWAP")
                        .await?,
                )?;
                for kind in [
                    "trigger",
                    "move_order_stop",
                    "chase",
                    "iceberg",
                    "twap",
                    "smart_iceberg",
                ] {
                    empty(
                        &self
                            .get(
                                "/api/v5/trade/orders-algo-pending",
                                &format!("instType=SWAP&ordType={kind}"),
                            )
                            .await?,
                    )?;
                }
                Ok(())
            }
        }
    }
    pub(super) async fn pending_stops(&self) -> Result<Value> {
        match self.venue {
            Venue::Gate => {
                self.get("/api/v4/futures/usdt/price_orders", "status=open")
                    .await
            }
            Venue::Binance => self.get("/fapi/v1/openAlgoOrders", "").await,
            Venue::Bitget => {
                self.get(
                    "/api/v3/trade/unfilled-strategy-orders",
                    "category=USDT-FUTURES",
                )
                .await
            }
            Venue::Okx => {
                self.get(
                    "/api/v5/trade/orders-algo-pending",
                    "instType=SWAP&ordType=conditional,oco",
                )
                .await
            }
        }
    }
    pub(crate) async fn verify_leverage(
        &self,
        symbol: &str,
        leverage: u16,
        mode: PositionMode,
    ) -> Result<()> {
        let name = self.venue.contract(symbol)?;
        let data = match self.venue {
            Venue::Gate => {
                let prefix = if mode == PositionMode::Dual {
                    "dual_comp/"
                } else {
                    ""
                };
                self.get(
                    &format!("/api/v4/futures/usdt/{prefix}positions/{name}"),
                    "",
                )
                .await?
            }
            Venue::Bitget => self.get("/api/v3/account/settings", "").await?,
            Venue::Binance => {
                if !self.demo {
                    ensure!(
                        self.get("/fapi/v1/feeBurn", "").await?["feeBurn"] == false,
                        "币安要求 USDT 手续费结算"
                    );
                }
                self.get("/fapi/v1/symbolConfig", &format!("symbol={name}"))
                    .await?
            }
            Venue::Okx => {
                self.get(
                    "/api/v5/account/leverage-info",
                    &format!("instId={name}&mgnMode=isolated"),
                )
                .await?
            }
        };
        check_leverage(self.venue, &name, mode, leverage, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn bitget_distinguishes_missing_symbol_cross_margin_and_wrong_side_leverage() {
        let mut data = json!({"holdMode":"hedge_mode","symbolConfigList":[]});
        let verify = |v: &Value| check_leverage(Venue::Bitget, "ETHUSDT", PositionMode::Dual, 5, v);
        assert!(
            verify(&data)
                .unwrap_err()
                .to_string()
                .contains("ETHUSDT USDT 永续配置")
        );
        data["symbolConfigList"] = json!([{"category":"USDT-FUTURES","symbol":"ETHUSDT","marginMode":"crossed","leverage":"5"}]);
        assert!(
            verify(&data)
                .unwrap_err()
                .to_string()
                .contains("当前为全仓")
        );
        data["symbolConfigList"][0]["marginMode"] = json!("isolated");
        data["symbolConfigList"][0]["leverage"] = json!(["5", "4"]);
        assert!(verify(&data).unwrap_err().to_string().contains("4 倍"));
        data["symbolConfigList"][0]["leverage"] = json!(["5", "5"]);
        verify(&data).unwrap();
        let one = data["symbolConfigList"][0].clone();
        data["symbolConfigList"].as_array_mut().unwrap().push(one);
        assert!(verify(&data).unwrap_err().to_string().contains("多条"));
    }
    #[test]
    fn require_both_leverages_and_matching_modes() -> Result<()> {
        let mode = PositionMode::Dual;
        for (venue, field, mut data) in [
            (
                Venue::Gate,
                "cross_leverage_limit",
                json!([{"contract":"ETH_USDT","mode":"dual_long","leverage":5},{"contract":"ETH_USDT","mode":"dual_short","leverage":"0","cross_leverage_limit":"5"}]),
            ),
            (
                Venue::Okx,
                "lever",
                json!([{"instId":"ETH-USDT-SWAP","posSide":"long","mgnMode":"isolated","lever":"5"},{"instId":"ETH-USDT-SWAP","posSide":"short","mgnMode":"isolated","lever":"5"}]),
            ),
        ] {
            let name = venue.contract("ETH_USDT")?;
            check_leverage(venue, &name, mode, 5, &data)?;
            data[1][field] = json!(4);
            assert!(check_leverage(venue, &name, mode, 5, &data).is_err());
            data.as_array_mut().unwrap().pop();
            assert!(check_leverage(venue, &name, mode, 5, &data).is_err());
        }
        let data = json!({"holdMode":"hedge_mode","symbolConfigList":[{"symbol":"ETHUSDT","category":"USDT-FUTURES","marginMode":"isolated","leverage":"5"}]});
        check_leverage(Venue::Bitget, "ETHUSDT", mode, 5, &data)?;
        assert!(check_leverage(Venue::Bitget, "ETHUSDT", PositionMode::Single, 5, &data).is_err());
        let data = json!([{"symbol":"ETHUSDT","marginType":"ISOLATED","isAutoAddMargin":false,"leverage":"5"}]);
        check_leverage(Venue::Binance, "ETHUSDT", mode, 5, &data)?;
        assert!(check_leverage(Venue::Binance, "ETHUSDT", mode, 10, &data).is_err());
        Ok(())
    }
}
