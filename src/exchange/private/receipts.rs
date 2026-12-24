//! An order is complete only after validated, unique execution records cover
//! the exact requested quantity. Ambiguity pauses the task for reconciliation.
use super::{Client, PositionMode, Venue, amount, orders::identifier};
use crate::{
    domain::Instrument,
    engine::{Order, Receipt},
    trading::ExternalFill,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::HashSet;

impl Client {
    pub(crate) async fn receipts(
        &self,
        instrument: &Instrument,
        mode: PositionMode,
        order: &Order,
        id: &str,
    ) -> Result<Vec<ExternalFill>> {
        let symbol = self.venue.contract(&instrument.symbol)?;
        let reply = match self.venue {
            Venue::Gate => {
                self.get(
                    "/api/v4/futures/usdt/my_trades",
                    &format!("contract={symbol}&order={id}&limit=100"),
                )
                .await?
            }
            Venue::Binance => {
                self.get(
                    "/fapi/v1/userTrades",
                    &format!("symbol={symbol}&orderId={id}&limit=100"),
                )
                .await?
            }
            Venue::Bitget => {
                self.get(
                    "/api/v3/trade/fills",
                    &format!("category=USDT-FUTURES&limit=100&orderId={id}"),
                )
                .await?
            }
            Venue::Okx => {
                self.get(
                    "/api/v5/trade/fills",
                    &format!("instType=SWAP&instId={symbol}&ordId={id}&limit=100"),
                )
                .await?
            }
        };
        parse(
            instrument,
            mode,
            order,
            id,
            &reply,
            chrono::Utc::now().timestamp(),
        )
    }
}

pub(super) fn parse(
    i: &Instrument,
    mode: PositionMode,
    o: &Order,
    ack: &str,
    res: &Value,
    now: i64,
) -> Result<Vec<ExternalFill>> {
    let v = i.exchange.parse::<Venue>()?;
    let symbol = v.contract(&i.symbol)?;
    let (contract, order, id, qty, price, time) = match v {
        Venue::Gate => ("contract", "order_id", "id", "size", "price", "create_time"),
        Venue::Binance => ("symbol", "orderId", "id", "qty", "price", "time"),
        Venue::Okx => ("instId", "ordId", "billId", "fillSz", "fillPx", "fillTime"),
        Venue::Bitget => (
            "symbol",
            "orderId",
            "execId",
            "execQty",
            "execPrice",
            "createdTime",
        ),
    };
    let rows = if v == Venue::Bitget {
        &res["list"]
    } else {
        res
    };
    let rows = rows.as_array().context("缺少逐笔成交列表")?;
    ensure!(rows.len() < 100, "逐笔成交可能被分页截断");
    let mut seen = HashSet::new();
    let mut result = vec![];
    let mut remaining = o.remaining();
    for r in rows {
        ensure!(
            r[contract] == symbol && identifier(&r[order])? == ack,
            "成交合约或委托编号不匹配"
        );
        let key = identifier(&r[id])?;
        ensure!(seen.insert(key.clone()), "交易所返回重复成交");
        let n = amount(&r[qty])?;
        let fee = match v {
            Venue::Gate => {
                ensure!(
                    o.buy() == (n > 0.)
                        && r["role"] != "maker"
                        && r["point_fee"]
                            .as_str()
                            .is_none_or(|s| s.parse::<f64>() == Ok(0.)),
                    "Gate 成交方向或费用不符"
                );
                if mode == PositionMode::Dual {
                    let closed = amount(&r["close_size"])?;
                    ensure!(
                        if o.action.increase() {
                            closed == 0.
                        } else {
                            closed.signum() == n.signum() && closed.abs() >= n.abs()
                        },
                        "Gate 成交开平方向不符"
                    );
                }
                amount(&r["fee"])?
            }
            Venue::Binance => {
                ensure!(
                    r["commissionAsset"] == "USDT"
                        && r["positionSide"] == mode.binance_side(o.side),
                    "币安计费币种或持仓方向不符"
                );
                amount(&r["commission"])?
            }
            Venue::Okx => {
                ensure!(
                    r["feeCcy"] == "USDT" && r["posSide"] == mode.pos_side(o.side),
                    "OKX 计费币种或持仓方向不符"
                );
                -amount(&r["fee"])?
            }
            Venue::Bitget => {
                ensure!(r["category"] == "USDT-FUTURES", "Bitget 合约类型不符");
                if mode == PositionMode::Dual {
                    let action = if o.action.increase() { "open" } else { "close" };
                    ensure!(
                        r["tradeSide"] == action
                            && r.get("posSide").is_none_or(|p| p == mode.pos_side(o.side)),
                        "Bitget 开平仓或持仓方向不符"
                    );
                }
                let details = r["feeDetail"]
                    .as_array()
                    .filter(|d| !d.is_empty())
                    .context("缺少逐笔手续费")?;
                let mut sum = 0.;
                for item in details {
                    ensure!(item["feeCoin"] == "USDT", "Bitget 手续费币种不符");
                    sum += amount(&item["fee"])?;
                }
                sum
            }
        };
        if v != Venue::Gate {
            ensure!(
                n > 0.
                    && r["side"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(if o.buy() {
                            "buy"
                        } else {
                            "sell"
                        })),
                "成交买卖方向不符"
            );
        }
        let raw = n.abs() / i.lot_size;
        let lots = raw.round() as i64;
        ensure!(
            lots > 0 && lots <= remaining && (raw - lots as f64).abs() < 1e-6,
            "成交数量与委托或合约步长不一致"
        );
        remaining -= lots;
        let price = amount(&r[price])?;
        ensure!(
            price > 0. && fee >= 0. && fee.is_finite(),
            "成交价或手续费无效"
        );
        let at = (amount(&r[time])? / if v == Venue::Gate { 1. } else { 1000. }).floor() as i64;
        ensure!(at >= o.visible_at && at <= now, "成交时间与委托时间不符");
        result.push(ExternalFill {
            id: key,
            receipt: Receipt {
                order_id: o.id,
                at,
                visible_at: now,
                lots,
                price,
                fee,
            },
        });
    }
    result.sort_by_key(|r| r.receipt.at);
    Ok(result)
}
