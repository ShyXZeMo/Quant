//! An exchange acknowledgement is only a lookup key for the fill journal.
//! Entries use a bounded IOC price. Reductions cannot reverse a position.
use super::{Client, MarginMode, PositionMode, Venue, single};
use crate::{
    domain::{Instrument, Side},
    engine::Order,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub(crate) struct Request {
    pub path: &'static str,
    pub body: Value,
    pub tag: String,
    pub protection: bool,
}
pub(super) fn identifier(v: &Value) -> Result<String> {
    let s = v
        .as_u64()
        .map(|id| id.to_string())
        .or_else(|| v.as_str().map(String::from))
        .context("交易所未返回有效编号")?;
    ensure!(
        !s.is_empty()
            && s.len() <= 48
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
        "返回的编号无效"
    );
    Ok(s)
}
pub(super) fn decimal(n: f64) -> Result<String> {
    ensure!(n.is_finite() && n > 0., "数量或价格无效");
    let s = format!("{n:.12}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    ensure!(
        trimmed != "0" && (trimmed.parse::<f64>()? - n).abs() <= n * 1e-9,
        "价格或数量无法按合约精度表达"
    );
    Ok(trimmed.to_owned())
}
impl Request {
    /// Both directions close via the venue's single-side reduce flag or
    /// explicit hedge leg. Never degrade a protective target to market.
    pub(crate) fn net_exit(
        i: &Instrument,
        mode: PositionMode,
        margin: MarginMode,
        o: &Order,
        client: &str,
        price: f64,
    ) -> Result<Self> {
        ensure!(
            o.reason == crate::engine::Reason::NetTarget
                && o.action == crate::engine::Action::Close
                && price.is_finite()
                && price > 0.,
            "净收益保护只允许有效的平仓限价"
        );
        Self::build(
            i,
            mode,
            margin,
            o,
            client,
            i.round_price(price, !o.buy()),
            true,
        )
    }

    pub(crate) fn order(
        i: &Instrument,
        mode: PositionMode,
        margin: MarginMode,
        o: &Order,
        client: &str,
        price: f64,
    ) -> Result<Self> {
        Self::build(i, mode, margin, o, client, price, false)
    }

    fn build(
        i: &Instrument,
        mode: PositionMode,
        margin: MarginMode,
        o: &Order,
        client: &str,
        price: f64,
        target: bool,
    ) -> Result<Self> {
        let venue = i.exchange.parse::<Venue>()?;
        let contract = venue.contract(&i.symbol)?;
        let reduce = !o.action.increase();
        let bounded = !reduce || target;
        let qty = decimal(o.remaining() as f64 * i.lot_size)?;
        let limit = decimal(price)?;
        let side = if o.buy() { "buy" } else { "sell" };
        ensure!(
            reduce
                || o.stop_pct
                    .is_some_and(|p| (0.0..100.).contains(&p) && p > 0.),
            "增加仓位要求有效止损"
        );
        let tag = if venue == Venue::Gate {
            format!("t-{client}")
        } else {
            client.into()
        };
        let dual = mode == PositionMode::Dual;
        let (path, body) = match venue {
            Venue::Gate => {
                let mut body = json!({"contract":contract,"price":if bounded{&limit}else{"0"},"tif":"ioc","text":tag,"reduce_only":reduce});
                if dual && o.action == crate::engine::Action::Close {
                    body["size"] = json!(0);
                    body["auto_size"] = json!(if o.side == Side::Long {
                        "close_long"
                    } else {
                        "close_short"
                    });
                } else {
                    body["size"] = json!(if o.buy() { qty } else { format!("-{qty}") });
                }
                ("/api/v4/futures/usdt/orders", body)
            }
            Venue::Bitget => {
                let mut b = json!({"category":"USDT-FUTURES","symbol":contract,"marginMode":margin.code(),"side":side,"clientOid":tag,
                    "qty":qty,"orderType":if bounded{"limit"}else{"market"}});
                if dual {
                    b["posSide"] = json!(mode.pos_side(o.side));
                } else {
                    b["reduceOnly"] = json!(if reduce { "yes" } else { "no" });
                }
                if bounded {
                    b["price"] = json!(limit);
                    b["timeInForce"] = json!("ioc");
                    b["pxAmendType"] = json!("no");
                }
                ("/api/v3/trade/place-order", b)
            }
            Venue::Okx => {
                let mut b = json!({"instId":contract,"tdMode":margin.trade_code(),"posSide":mode.pos_side(o.side),"clOrdId":tag,"side":side,"sz":qty,
                    "ordType":if bounded{"ioc"}else{"market"}});
                if !dual {
                    b["reduceOnly"] = json!(reduce);
                }
                if bounded {
                    b["px"] = json!(limit);
                }
                ("/api/v5/trade/order", b)
            }
            Venue::Binance => {
                let mut b = json!({"symbol":contract,"newClientOrderId":tag,"quantity":qty,"side":side.to_uppercase(),"positionSide":mode.binance_side(o.side),
                    "type":if bounded{"LIMIT"}else{"MARKET"},"newOrderRespType":"RESULT"});
                if !dual {
                    b["reduceOnly"] = json!(if reduce { "true" } else { "false" });
                }
                if bounded {
                    b["timeInForce"] = json!("IOC");
                    b["price"] = json!(limit);
                }
                ("/fapi/v1/order", b)
            }
        };
        Ok(Self {
            path,
            body,
            tag,
            protection: false,
        })
    }

    pub(crate) fn protection(
        i: &Instrument,
        mode: PositionMode,
        margin: MarginMode,
        side: Side,
        client: &str,
        stop: f64,
        lots: i64,
    ) -> Result<Self> {
        let venue = i.exchange.parse::<Venue>()?;
        let contract = venue.contract(&i.symbol)?;
        let price = decimal(stop)?;
        let long = side == Side::Long;
        let exit = if long { "sell" } else { "buy" };
        let tag = if venue == Venue::Gate {
            format!("t-{client}")
        } else {
            client.to_owned()
        };
        ensure!(lots > 0, "保护单必须有对应持仓");
        let dual = mode == PositionMode::Dual;
        let (path, body) = match venue {
            Venue::Gate => {
                let mut initial = json!({"contract":contract,"size":0,"price":"0","reduce_only":true,"tif":"ioc","text":tag});
                if dual {
                    initial["auto_size"] = json!(if long { "close_long" } else { "close_short" });
                } else {
                    initial["close"] = json!(true);
                }
                (
                    "/api/v4/futures/usdt/price_orders",
                    json!({
                        "initial":initial,
                        "trigger":{"strategy_type":0,"price_type":1,"price":price,"rule":if long{2}else{1},"expiration":86400},
                        "order_type":if long{"close-long-position"}else{"close-short-position"}
                    }),
                )
            }
            Venue::Bitget => {
                let mut body = json!({"category":"USDT-FUTURES","symbol":contract,
                    "type":"tpsl","clientOid":tag,"marginMode":margin.code(),"tpslMode":"full","side":exit,
                    "slTriggerBy":"mark","slOrderType":"market","stopLoss":price});
                if dual {
                    body["posSide"] = json!(mode.pos_side(side));
                } else {
                    body["reduceOnly"] = json!("yes");
                }
                ("/api/v3/trade/place-strategy-order", body)
            }
            Venue::Okx => {
                let mut body = json!({"instId":contract,"tdMode":margin.trade_code(),"posSide":mode.pos_side(side),"ordType":"conditional",
                    "side":exit,"algoClOrdId":tag,"slTriggerPx":price,"slOrdPx":"-1","slTriggerPxType":"mark"});
                if dual {
                    body["sz"] = json!(decimal(lots as f64 * i.lot_size)?);
                } else {
                    body["closeFraction"] = json!("1");
                    body["reduceOnly"] = json!(true);
                    body["cxlOnClosePos"] = json!(true);
                }
                ("/api/v5/trade/order-algo", body)
            }
            Venue::Binance => (
                "/fapi/v1/algoOrder",
                json!({"symbol":contract,"algoType":"CONDITIONAL","type":"STOP_MARKET",
                "clientAlgoId":tag,"side":exit.to_uppercase(),"positionSide":mode.binance_side(side),"workingType":"MARK_PRICE",
                "triggerPrice":price,"closePosition":"true","priceProtect":"FALSE"}),
            ),
        };
        Ok(Self {
            path,
            body,
            tag,
            protection: true,
        })
    }
    // OKX long/short stops use explicit quantity. Amend the existing
    // protective order in place to avoid an unprotected cancel/replace gap.
    pub(crate) fn resize_okx(
        i: &Instrument,
        id: &str,
        tag: &str,
        lots: i64,
        stop: f64,
    ) -> Result<Self> {
        ensure!(i.exchange == "okx" && lots > 0, "保护单数量或平台错误");
        let body = json!({"instId":Venue::Okx.contract(&i.symbol)?,"algoId":id,"reqId":tag,"cxlOnFail":false,
            "newSz":decimal(lots as f64*i.lot_size)?,"newSlTriggerPx":decimal(stop)?,"newSlOrdPx":"-1","newSlTriggerPxType":"mark"});
        Ok(Self {
            path: "/api/v5/trade/amend-algos",
            body,
            tag: tag.into(),
            protection: true,
        })
    }
    pub(super) fn ack(&self, venue: Venue, reply: &Value) -> Result<String> {
        let (row, key, id) = match venue {
            Venue::Gate => {
                if !self.protection {
                    ensure!(
                        reply["contract"] == self.body["contract"] && reply["text"] == self.tag,
                        "Gate 回应合约或委托标识不一致"
                    );
                }
                return identifier(&reply["id"]);
            }
            Venue::Bitget => (reply, "clientOid", "orderId"),
            Venue::Okx => {
                let row = single(reply, "OKX 委托回执", |_| true)?;
                ensure!(row["sCode"] == "0", "OKX 未确认委托");
                if self.path == "/api/v5/trade/amend-algos" {
                    ensure!(
                        row["algoId"] == self.body["algoId"],
                        "OKX 返回了其他保护单编号"
                    );
                    (row, "reqId", "algoId")
                } else if self.protection {
                    (row, "algoClOrdId", "algoId")
                } else {
                    (row, "clOrdId", "ordId")
                }
            }
            Venue::Binance => {
                ensure!(reply["symbol"] == self.body["symbol"], "币安委托合约不一致");
                if self.protection {
                    (reply, "clientAlgoId", "algoId")
                } else {
                    (reply, "clientOrderId", "orderId")
                }
            }
        };
        if row[key] != self.tag {
            bail!("交易所返回的委托标识与请求不一致");
        }
        identifier(&row[id])
    }
}

impl Client {
    pub(crate) async fn cancel_protection(&self, i: &Instrument, stop_id: &str) -> Result<()> {
        ensure!(self.can_dispatch(), "实盘交易已关闭");
        let symbol = self.venue.contract(&i.symbol)?;
        match self.venue {
            Venue::Gate => {
                self.delete(&format!("/api/v4/futures/usdt/price_orders/{stop_id}"), "")
                    .await?;
            }
            Venue::Binance => {
                self.delete("/fapi/v1/algoOrder", &format!("algoId={stop_id}"))
                    .await?;
            }
            Venue::Bitget => {
                self.call(
                    "/api/v3/trade/cancel-strategy-order",
                    "",
                    Some(&json!({"orderId":stop_id})),
                )
                .await?;
            }
            Venue::Okx => {
                self.call(
                    "/api/v5/trade/cancel-algos",
                    "",
                    Some(&json!([{"algoId":stop_id,"instId":symbol}])),
                )
                .await?;
            }
        }
        Ok(())
    }
    pub(crate) async fn dispatch(&self, request: &Request) -> Result<String> {
        ensure!(self.can_dispatch(), "实盘交易已关闭");
        let reply = self.call(request.path, "", Some(&request.body)).await?;
        request.ack(self.venue, &reply)
    }
}
