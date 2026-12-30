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
// Only explicitly registered sibling contracts may be omitted. A missing
// identifier remains in the response and fails the normal strict check.
// Never treat a full/truncated page as an empty target order book.
fn scoped(venue: Venue, mut rows: Value, peers: &[String], stops: bool) -> Result<Value> {
    if peers.is_empty() {
        return Ok(rows);
    }
    let list = rows
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("无法核验挂单列表"))?;
    ensure!(list.len() < 100, "挂单分页未核验完整");
    list.retain(|row| {
        let contract = match venue {
            Venue::Gate if stops => &row["initial"]["contract"],
            Venue::Gate => &row["contract"],
            Venue::Okx => &row["instId"],
            Venue::Binance | Venue::Bitget => &row["symbol"],
        };
        !contract
            .as_str()
            .is_some_and(|s| peers.iter().any(|p| p == s))
    });
    Ok(rows)
}

impl Client {
    pub(crate) async fn verify_flat_orders(&self, peers: &[String]) -> Result<()> {
        self.verify_no_ordinary_orders(peers).await?;
        empty(&self.pending_stops(peers).await?)
    }
    pub(crate) async fn verify_no_ordinary_orders(&self, peers: &[String]) -> Result<()> {
        let rows = match self.venue {
            Venue::Gate => {
                self.get("/api/v4/futures/usdt/orders", "status=open")
                    .await?
            }
            Venue::Binance => self.get("/fapi/v1/openOrders", "").await?,
            Venue::Bitget => return self.bitget_orders("USDT-FUTURES", peers).await,
            Venue::Okx => return self.okx_orders("SWAP", peers).await,
        };
        empty(&scoped(self.venue, rows, peers, false)?)
    }

    async fn bitget_orders(&self, category: &str, peers: &[String]) -> Result<()> {
        let mut result = self
            .get(
                "/api/v3/trade/unfilled-orders",
                &format!("category={category}&limit=100"),
            )
            .await?;
        ensure!(
            result["cursor"].is_null() || result["cursor"] == "",
            "Bitget 挂单分页未核验完整"
        );
        empty(&scoped(
            self.venue,
            result.get_mut("list").map(Value::take).unwrap_or_default(),
            peers,
            false,
        )?)
    }

    async fn okx_orders(&self, instrument: &str, peers: &[String]) -> Result<()> {
        let rows = self
            .get(
                "/api/v5/trade/orders-pending",
                &format!("instType={instrument}"),
            )
            .await?;
        empty(&scoped(self.venue, rows, peers, false)?)?;
        for kind in [
            "trigger",
            "move_order_stop",
            "chase",
            "iceberg",
            "twap",
            "smart_iceberg",
        ] {
            let rows = self
                .get(
                    "/api/v5/trade/orders-algo-pending",
                    &format!("instType={instrument}&ordType={kind}"),
                )
                .await?;
            empty(&scoped(self.venue, rows, peers, true)?)?;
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
                        self.bitget_orders(category, &[]),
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
                self.okx_orders("FUTURES", &[]).await?;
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

    pub(super) async fn pending_stops(&self, peers: &[String]) -> Result<Value> {
        let raw = match self.venue {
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
        }?;
        let rows = scoped(self.venue, raw, peers, true)?;
        if self.venue == Venue::Bitget
            && let Some(list) = rows.as_array()
        {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolated_order_check_excludes_only_registered_exact_contracts() -> Result<()> {
        for (venue, symbol, key) in [
            (Venue::Gate, "BTC_USDT", "contract"),
            (Venue::Bitget, "BTCUSDT", "symbol"),
            (Venue::Okx, "BTC-USDT-SWAP", "instId"),
            (Venue::Binance, "BTCUSDT", "symbol"),
        ] {
            let peers = [symbol.to_owned()];
            for stop in [false, true] {
                let row = |s: &str| {
                    if venue == Venue::Gate && stop {
                        json!({"initial":{"contract":s}})
                    } else {
                        json!({(key):s})
                    }
                };
                let other = row(symbol);
                let own = row(&symbol.replace("BTC", "ETH"));
                let unknown = row(&format!("{symbol}X"));
                let malformed = json!({"id":"unexpected"});
                let raw = json!([other, own, unknown, malformed]);
                assert_eq!(scoped(venue, raw.clone(), &[], stop)?, raw);
                assert_eq!(
                    scoped(venue, raw, &peers, stop)?,
                    json!([own, unknown, malformed])
                );
                empty(&scoped(venue, json!([other]), &peers, stop)?)?;
                assert!(scoped(venue, json!({}), &peers, stop).is_err());
                assert!(scoped(venue, Value::Array(vec![other; 100]), &peers, stop).is_err());
            }
        }
        Ok(())
    }
}
