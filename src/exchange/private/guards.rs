//! Reconcile the exact set of owned protection orders. Never cancel an
//! unfamiliar order or require the other leg to be flat.
use super::{Client, PositionMode, Venue, amount, orders::identifier};
use crate::domain::{Instrument, Side};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct Guard {
    pub id: String,
    pub stop: f64,
    pub lots: i64,
}

#[derive(Default)]
pub(crate) struct Guards(pub [Option<Guard>; 2]);

impl Guards {
    pub fn check_exposure(&self, expected: [i64; 2]) -> Result<()> {
        for side in Side::BOTH {
            let i = side.index();
            ensure!(
                self.0[i].as_ref().map_or(0, |g| g.lots) == expected[i],
                "保护单数量与当前分侧持仓不一致"
            );
        }
        Ok(())
    }

    // Auto-cancellation is allowed only for the leg just observed flat.
    fn reconcile(
        &self,
        i: &Instrument,
        mode: PositionMode,
        list: &Value,
        closing: Option<Side>,
    ) -> Result<bool> {
        let venue = i.exchange.parse::<Venue>()?;
        let symbol = venue.contract(&i.symbol)?;
        let mut found = [false; 2];
        for row in list.as_array().context("无法核验保护委托列表")? {
            let key = match venue {
                Venue::Gate => "id",
                Venue::Bitget => "orderId",
                _ => "algoId",
            };
            let id = identifier(&row[key])?;
            let side = Side::BOTH
                .into_iter()
                .find(|s| self.0[s.index()].as_ref().is_some_and(|g| g.id == id))
                .context("发现非当前任务的条件单")?;
            let guard = self.0[side.index()].as_ref().unwrap();
            let exit = if side == Side::Long { "sell" } else { "buy" };
            let (valid, price) = match venue {
                Venue::Gate => (
                    row["initial"]["contract"] == symbol
                        && row["trigger"]["price_type"] == 1
                        && row["trigger"]["rule"] == if side == Side::Long { 2 } else { 1 }
                        && row["order_type"]
                            == if side == Side::Long {
                                "close-long-position"
                            } else {
                                "close-short-position"
                            },
                    &row["trigger"]["price"],
                ),
                Venue::Bitget => (
                    row["symbol"] == symbol
                        && row["side"] == exit
                        && row["slTriggerBy"] == "mark"
                        && row["slOrderType"] == "market"
                        && (mode == PositionMode::Single || row["posSide"] == mode.pos_side(side)),
                    &row["stopLoss"],
                ),
                Venue::Binance => (
                    row["symbol"] == symbol
                        && row["side"] == exit.to_uppercase()
                        && row["workingType"] == "MARK_PRICE"
                        && (row["closePosition"] == true || row["closePosition"] == "true")
                        && row["positionSide"] == mode.binance_side(side),
                    &row["triggerPrice"],
                ),
                Venue::Okx => (
                    row["instId"] == symbol
                        && row["posSide"] == mode.pos_side(side)
                        && row["slTriggerPxType"] == "mark"
                        && row["slOrdPx"] == "-1"
                        && row["side"] == exit
                        && (mode == PositionMode::Single
                            || (amount(&row["sz"])? / i.lot_size - guard.lots as f64).abs() < 1e-6),
                    &row["slTriggerPx"],
                ),
            };
            ensure!(
                !found[side.index()]
                    && valid
                    && (amount(price)? - guard.stop).abs() <= i.tick_size * 1e-6,
                "保护单的合约、方向、触发价或数量不符"
            );
            found[side.index()] = true;
        }
        for side in Side::BOTH {
            if self.0[side.index()].is_some() && Some(side) != closing {
                ensure!(
                    found[side.index()],
                    "未找到在仓方向对应的保护单，请立即核对交易所"
                );
            }
        }
        Ok(closing.is_some_and(|s| found[s.index()]))
    }

    pub async fn verify(
        &self,
        api: &Client,
        i: &Instrument,
        mode: PositionMode,
        peers: &[String],
    ) -> Result<()> {
        self.reconcile(i, mode, &api.pending_stops(peers).await?, None)?;
        Ok(())
    }

    pub async fn retire(
        &mut self,
        api: &Client,
        i: &Instrument,
        mode: PositionMode,
        side: Side,
        peers: &[String],
    ) -> Result<()> {
        let pending = super::confirm_read("retire_check", || api.pending_stops(peers)).await?;
        let present = self.reconcile(i, mode, &pending, Some(side))?;
        let old = self.0[side.index()]
            .take()
            .context("已平仓方向缺少保护单记录")?;
        if present {
            api.cancel_protection(i, &old.id).await?;
            super::confirm_read("retire_verified", || self.verify(api, i, mode, peers)).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn retiring_one_side_preserves_and_verifies_the_other() -> Result<()> {
        let mode = PositionMode::Dual;
        let i = Instrument {
            exchange: "okx".into(),
            symbol: "ETH_USDT".into(),
            lot_size: 0.01,
            tick_size: 0.1,
            contract_size: 1.,
        };
        let g = Guards([
            Some(Guard {
                id: "11".into(),
                stop: 1900.,
                lots: 5,
            }),
            Some(Guard {
                id: "22".into(),
                stop: 2120.,
                lots: 3,
            }),
        ]);
        let long = json!({"algoId":"11","instId":"ETH-USDT-SWAP","side":"sell","posSide":"long","slTriggerPx":"1900","sz":"0.05","slTriggerPxType":"mark","slOrdPx":"-1"});
        let short = json!({"algoId":"22","instId":"ETH-USDT-SWAP","side":"buy","posSide":"short","slTriggerPx":"2120","sz":"0.03","slTriggerPxType":"mark","slOrdPx":"-1"});
        g.check_exposure([5, 3])?;
        assert!(g.check_exposure([3, 5]).is_err());
        for (closed, other, current) in [(Side::Long, &short, &long), (Side::Short, &long, &short)]
        {
            let verify = |rows: &Value| g.reconcile(&i, mode, rows, Some(closed));
            assert!(verify(&json!([other, current]))?);
            assert!(!verify(&json!([other]))?);
            assert!(g.reconcile(&i, mode, &json!([other]), None).is_err());
            for bad in [
                json!([]),
                json!([current]),
                json!([other, other]),
                json!([other,current,{"algoId":"33"}]),
            ] {
                assert!(verify(&bad).is_err());
            }
            for (key, value) in [
                ("sz", "0.06"),
                ("slTriggerPx", "1700"),
                ("posSide", "net"),
                ("slTriggerPxType", "last"),
                ("instId", "BTC-USDT-SWAP"),
            ] {
                let mut wrong = other.clone();
                wrong[key] = json!(value);
                assert!(verify(&json!([wrong])).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn protection_reply_must_identify_the_matching_stop_across_venues() -> Result<()> {
        let mut i = Instrument {
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
            lot_size: 0.01,
            tick_size: 0.1,
            contract_size: 1.,
        };
        let g = Guards([
            None,
            Some(Guard {
                id: "22".into(),
                stop: 2120.,
                lots: 3,
            }),
        ]);
        for (venue, mut stop) in [
            (
                "gate",
                json!({"id":22,"initial":{"contract":"ETH_USDT"},"order_type":"close-short-position","trigger":{"price":"2120","price_type":1,"rule":1}}),
            ),
            (
                "bitget",
                json!({"orderId":"22","symbol":"ETHUSDT","posSide":"short","side":"buy","slTriggerBy":"mark","slOrderType":"market","stopLoss":"2120"}),
            ),
            (
                "binance",
                json!({"algoId":22,"symbol":"ETHUSDT","side":"BUY","positionSide":"SHORT","workingType":"MARK_PRICE","closePosition":true,"triggerPrice":"2120"}),
            ),
        ] {
            i.exchange = venue.into();
            g.reconcile(&i, PositionMode::Dual, &json!([stop]), None)?;
            match venue {
                "gate" => stop["order_type"] = json!("close-long-position"),
                "bitget" => stop["posSide"] = json!("long"),
                _ => stop["positionSide"] = json!("LONG"),
            }
            assert!(
                g.reconcile(&i, PositionMode::Dual, &json!([stop]), None)
                    .is_err()
            );
        }
        Ok(())
    }
}
