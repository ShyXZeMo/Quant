//! Read-only checks for launch, opening orders and owner-approved mode changes.
use super::{BitgetMargin, Client, PositionMode, Venue, amount, single};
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
    margin: BitgetMargin,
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
        Venue::Bitget => super::bitget::Target {
            name,
            margin,
            mode,
            leverage,
        }
        .verify(data)?,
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
            Venue::Bitget => self.bitget_orders("USDT-FUTURES").await,
            Venue::Okx => self.okx_orders("SWAP").await,
        }
    }

    async fn bitget_orders(&self, category: &str) -> Result<()> {
        let result = self
            .get(
                "/api/v3/trade/unfilled-orders",
                &format!("category={category}&limit=100"),
            )
            .await?;
        ensure!(
            result["cursor"].is_null() || result["cursor"] == "",
            "Bitget 挂单分页未核验完整"
        );
        empty(&result["list"])
    }

    async fn okx_orders(&self, instrument: &str) -> Result<()> {
        empty(
            &self
                .get(
                    "/api/v5/trade/orders-pending",
                    &format!("instType={instrument}"),
                )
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
                        &format!("instType={instrument}&ordType={kind}"),
                    )
                    .await?,
            )?;
        }
        Ok(())
    }

    // Changing mode can affect more than the contract being launched.
    // Never close positions, cancel orders or send credentials to new hosts.
    pub(crate) async fn verify_switch_scope(&self, from: PositionMode) -> Result<()> {
        match self.venue {
            Venue::Bitget => {
                let balance = self.get("/api/v3/account/assets", "").await?;
                for category in ["COIN-FUTURES", "USDC-FUTURES"] {
                    let params = format!("category={category}");
                    let (rows, _, stops) = tokio::try_join!(
                        self.get("/api/v3/position/current-position", &params),
                        self.bitget_orders(category),
                        self.get("/api/v3/trade/unfilled-strategy-orders", &params)
                    )?;
                    ensure!(
                        super::snapshot::bitget_positions(&rows, &balance, from.name())?.is_empty(),
                        "Bitget 其他合约仍有仓位，无法切换持仓模式"
                    );
                    empty(&stops)?;
                }
            }
            Venue::Okx => {
                let rows = self
                    .get("/api/v5/account/positions", "instType=FUTURES")
                    .await?;
                ensure!(
                    rows.as_array().is_some_and(|rows| rows
                        .iter()
                        .all(|r| amount(&r["pos"]).is_ok_and(|n| n == 0.))),
                    "OKX 交割合约仍有仓位或无法核验，无法切换持仓模式"
                );
                self.okx_orders("FUTURES").await?;
                empty(
                    &self
                        .get(
                            "/api/v5/trade/orders-algo-pending",
                            "instType=FUTURES&ordType=conditional,oco",
                        )
                        .await?,
                )?;
            }
            // Gate uses the USDT settlement account already checked. Binance's
            // shared mode endpoint rejects open positions/orders on either book.
            Venue::Gate | Venue::Binance => {}
        }
        Ok(())
    }

    pub(super) async fn pending_stops(&self) -> Result<Value> {
        match self.venue {
            Venue::Gate => {
                self.get("/api/v4/futures/usdt/price_orders", "status=open")
                    .await
            }
            Venue::Binance => self.get("/fapi/v1/openAlgoOrders", "").await,
            Venue::Bitget => {
                let rows = self
                    .get(
                        "/api/v3/trade/unfilled-strategy-orders",
                        "category=USDT-FUTURES",
                    )
                    .await?;
                if let Some(list) = rows.as_array() {
                    for row in list {
                        if let Some(m) = row.get("marginMode") {
                            ensure!(
                                BitgetMargin::parse(m)? == self.bitget_margin,
                                "Bitget 挂单保证金模式与任务不符"
                            );
                        }
                    }
                }
                Ok(rows)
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
        check_leverage(self.venue, &name, mode, leverage, self.bitget_margin, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn bitget_distinguishes_missing_symbol_cross_margin_and_wrong_side_leverage() {
        let mut data = json!({"holdMode":"hedge_mode","symbolConfigList":[]});
        let verify = |v: &Value| {
            check_leverage(
                Venue::Bitget,
                "ETHUSDT",
                PositionMode::Dual,
                5,
                BitgetMargin::Isolated,
                v,
            )
        };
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
            check_leverage(venue, &name, mode, 5, BitgetMargin::Isolated, &data)?;
            data[1][field] = json!(4);
            assert!(check_leverage(venue, &name, mode, 5, BitgetMargin::Isolated, &data).is_err());
            data.as_array_mut().unwrap().pop();
            assert!(check_leverage(venue, &name, mode, 5, BitgetMargin::Isolated, &data).is_err());
        }
        let data = json!({"holdMode":"hedge_mode","symbolConfigList":[{"symbol":"ETHUSDT","category":"USDT-FUTURES","marginMode":"isolated","leverage":"5"}]});
        check_leverage(
            Venue::Bitget,
            "ETHUSDT",
            mode,
            5,
            BitgetMargin::Isolated,
            &data,
        )?;
        assert!(
            check_leverage(
                Venue::Bitget,
                "ETHUSDT",
                PositionMode::Single,
                5,
                BitgetMargin::Isolated,
                &data
            )
            .is_err()
        );
        let data = json!([{"symbol":"ETHUSDT","marginType":"ISOLATED","isAutoAddMargin":false,"leverage":"5"}]);
        check_leverage(
            Venue::Binance,
            "ETHUSDT",
            mode,
            5,
            BitgetMargin::Isolated,
            &data,
        )?;
        assert!(
            check_leverage(
                Venue::Binance,
                "ETHUSDT",
                mode,
                10,
                BitgetMargin::Isolated,
                &data
            )
            .is_err()
        );
        Ok(())
    }
}
