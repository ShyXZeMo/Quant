//! Read-only checks for launch, opening orders and owner-approved mode changes.
use super::{Client, MarginMode, PositionMode, Venue, amount};
use anyhow::{Result, ensure};
use serde_json::Value;

fn empty(v: &Value) -> Result<()> {
    ensure!(
        v.as_array().is_some_and(Vec::is_empty),
        "发现未结委托或无法核验挂单列表"
    );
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
                                MarginMode::parse(m)? == self.margin,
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
}
