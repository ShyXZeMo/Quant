//! Compare the exact contract and both hedge legs before issuing a review.
//! No credentials, balances or raw exchange responses enter the proposal.
mod write;
use super::{Client, MarginMode, PositionMode, Venue, amount, single};
use crate::domain::Side;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Level {
    pub margin: MarginMode,
    pub leverage: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leverage_max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Adjustment {
    pub(crate) account_id: String,
    pub(crate) symbol: String,
    pub(crate) from: PositionMode,
    pub(crate) to: PositionMode,
    pub(crate) leverage: u16,
    pub(crate) margin: MarginMode,
    current: Vec<Level>,
}

impl Adjustment {
    /// Only fields entered in the confirmed contract review. This is not a
    /// fresh exchange snapshot and does not prove a change succeeded.
    pub(crate) fn review_summary(&self) -> Value {
        serde_json::json!({
            "mode_before":self.from, "mode_target":self.to, "levels_before":self.current,
            "target_margin":self.margin, "target_leverage": self.leverage,
        })
    }
}

fn gate_level(row: &Value) -> Result<Level> {
    // Gate is replacing the old zero-leverage sentinel with explicit fields.
    let legacy = row
        .get("leverage")
        .filter(|v| !v.is_null() && *v != "")
        .map(amount)
        .transpose()?;
    let margin = match row
        .get("pos_margin_mode")
        .filter(|v| !v.is_null() && *v != "")
    {
        Some(m) => MarginMode::parse(m)?,
        None => {
            if legacy.context("Gate 未提供仓位保证金模式")? == 0. {
                MarginMode::Crossed
            } else {
                MarginMode::Isolated
            }
        }
    };
    let leverage = match row.get("lever").filter(|v| !v.is_null() && *v != "") {
        Some(v) => amount(v)?,
        None if margin == MarginMode::Crossed => amount(&row["cross_leverage_limit"])?,
        None => legacy.context("Gate 未提供逐仓杠杆")?,
    };
    // A zero cross limit means the venue maximum, not a match for a
    // specified numeric leverage. It may only be replaced after approval.
    ensure!(
        leverage > 0. || leverage == 0. && margin == MarginMode::Crossed,
        "Gate 杠杆设置无效"
    );
    let leverage_max = row
        .get("leverage_max")
        .filter(|v| !v.is_null() && *v != "")
        .map(amount)
        .transpose()
        .context("Gate 当前风险档位杠杆上限无效")?;
    ensure!(
        leverage_max.is_none_or(|max| max.is_finite() && max > 0.),
        "Gate 当前风险档位杠杆上限无效"
    );
    Ok(Level {
        margin,
        leverage,
        leverage_max,
    })
}

fn decode(
    venue: Venue,
    name: &str,
    mode: PositionMode,
    margin: MarginMode,
    data: &Value,
) -> Result<Vec<Level>> {
    let values = match venue {
        Venue::Gate if mode == PositionMode::Dual => {
            ensure!(
                data.as_array().is_some_and(|r| r.len() == 2),
                "Gate 双向持仓设置不完整"
            );
            ["dual_long", "dual_short"]
                .into_iter()
                .map(|label| {
                    gate_level(single(
                        data,
                        &format!("Gate {name} {label} 持仓配置"),
                        |r| r["contract"] == name && r["mode"] == label,
                    )?)
                })
                .collect::<Result<_>>()?
        }
        Venue::Gate => {
            ensure!(
                data["contract"] == name && data["mode"] == "single",
                "Gate 合约或持仓模式不符"
            );
            vec![gate_level(data)?]
        }
        Venue::Binance => {
            let row = single(data, &format!("币安 {name} 合约配置"), |r| {
                r["symbol"] == name
            })?;
            ensure!(
                row["isAutoAddMargin"] == "false" || row["isAutoAddMargin"] == false,
                "请核对并关闭币安自动追加保证金，未更改账户设置"
            );
            let leverage = amount(&row["leverage"])?;
            ensure!(leverage > 0., "币安杠杆设置无效");
            vec![Level {
                margin: MarginMode::parse(&row["marginType"])?,
                leverage,
                leverage_max: None,
            }]
        }
        Venue::Bitget => super::bitget::levels(name, margin, mode, data)?,
        Venue::Okx => {
            let separate = mode == PositionMode::Dual && margin == MarginMode::Isolated;
            let mut levels = vec![];
            for side in Side::BOTH {
                let pos = if separate { mode.pos_side(side) } else { "net" };
                let row = single(
                    data,
                    &format!("OKX {name} {pos} {}杠杆", margin.label()),
                    |r| {
                        r["instId"] == name
                            && r["mgnMode"] == margin.trade_code()
                            && (r["posSide"] == pos
                                || margin == MarginMode::Crossed
                                    && (r["posSide"] == "" || r["posSide"].is_null()))
                    },
                )?;
                let leverage = amount(&row["lever"])?;
                ensure!(leverage > 0., "OKX 杠杆设置无效");
                levels.push(Level {
                    margin,
                    leverage,
                    leverage_max: None,
                });
                if !separate {
                    break;
                }
            }
            levels
        }
    };
    Ok(values)
}

fn check_tier(name: &str, target: u16, levels: &[Level]) -> Result<()> {
    if let Some(maximum) = levels
        .iter()
        .filter_map(|l| l.leverage_max)
        .reduce(f64::min)
    {
        ensure!(
            f64::from(target) <= maximum,
            "Gate {name} 当前风险档位的杠杆上限为 {maximum} 倍，目标 {target} 倍超出范围。请重新核对合约设置"
        );
    }
    Ok(())
}

pub(super) fn verify(
    venue: Venue,
    name: &str,
    margin: Option<MarginMode>,
    leverage: u16,
    levels: &[Level],
) -> Result<()> {
    let venue = match venue {
        Venue::Gate => "Gate",
        Venue::Okx => "OKX",
        Venue::Binance => "币安",
        Venue::Bitget => "Bitget",
    };
    ensure!(
        !levels.is_empty(),
        "{venue} 未返回 {name} USDT 永续配置，请在网页启动时核对"
    );
    check_tier(name, leverage, levels)?;
    for level in levels {
        if let Some(expected) = margin {
            ensure!(
                level.margin == expected,
                "{venue} {name} 当前为{}，本次设置为{}。请在网页启动时确认修改",
                level.margin.label(),
                expected.label()
            );
        }
        ensure!(
            level.leverage == f64::from(leverage),
            "{venue} {name} 杠杆为 {} 倍，策略要求 {leverage} 倍。请在网页启动时确认修改",
            level.leverage
        );
    }
    Ok(())
}

impl Client {
    async fn contract_levels(&self, symbol: &str, mode: PositionMode) -> Result<Vec<Level>> {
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
                        "币安要求 USDT 手续费结算，请先核对手续费设置"
                    );
                }
                self.get("/fapi/v1/symbolConfig", &format!("symbol={name}"))
                    .await?
            }
            Venue::Okx => {
                self.get(
                    "/api/v5/account/leverage-info",
                    &format!("instId={name}&mgnMode={}", self.margin.trade_code()),
                )
                .await?
            }
        };
        decode(self.venue, &name, mode, self.margin, &data)
    }

    pub(crate) async fn verify_leverage(
        &self,
        symbol: &str,
        leverage: u16,
        mode: PositionMode,
    ) -> Result<()> {
        verify(
            self.venue,
            &self.venue.contract(symbol)?,
            (!self.keep_gate_margin).then_some(self.margin),
            leverage,
            &self.contract_levels(symbol, mode).await?,
        )
    }

    pub(crate) async fn adjustment(
        &self,
        account_id: &str,
        symbol: &str,
        from: PositionMode,
        to: PositionMode,
        leverage: u16,
    ) -> Result<Option<Adjustment>> {
        let current = self.contract_levels(symbol, from).await?;
        check_tier(symbol, leverage, &current)?;
        if from == to
            && !current.is_empty()
            && current.iter().all(|l| {
                (self.keep_gate_margin || l.margin == self.margin)
                    && l.leverage == f64::from(leverage)
            })
        {
            return Ok(None);
        }
        if self.venue == Venue::Binance {
            let name = self.venue.contract(symbol)?;
            // With an empty account the first tier is the upper bound. Never
            // change margin first when the requested leverage is impossible.
            let data = self
                .get("/fapi/v1/leverageBracket", &format!("symbol={name}"))
                .await?;
            let row = if data.is_array() {
                single(&data, "币安杠杆档位", |r| r["symbol"] == name)?
            } else {
                &data
            };
            ensure!(row["symbol"] == name, "币安杠杆档位合约不匹配");
            let tier = single(&row["brackets"], "币安首档杠杆", |v| {
                v["bracket"] == 1
            })?;
            let max = amount(&tier["initialLeverage"])?;
            ensure!(
                f64::from(leverage) <= max,
                "币安 {name} 账户最高 {max} 倍，无法设置为 {leverage} 倍。未修改交易所或策略"
            );
        }
        let margin = if self.keep_gate_margin {
            let margin = current.first().context("Gate 当前保证金模式未知")?.margin;
            ensure!(
                current.iter().all(|l| l.margin == margin),
                "Gate 多空两侧保证金模式不同，请先在策略中指定统一的保证金模式"
            );
            margin
        } else {
            self.margin
        };
        Ok(Some(Adjustment {
            account_id: account_id.to_owned(),
            symbol: symbol.to_owned(),
            from,
            to,
            leverage,
            margin,
            current,
        }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn check_leverage(
        venue: Venue,
        name: &str,
        mode: PositionMode,
        leverage: u16,
        margin: MarginMode,
        data: &Value,
    ) -> Result<()> {
        let levels = decode(venue, name, mode, margin, data)?;
        verify(
            venue,
            name,
            (venue != Venue::Gate).then_some(margin),
            leverage,
            &levels,
        )
    }
    #[test]
    fn bitget_distinguishes_missing_symbol_cross_margin_and_wrong_side_leverage() {
        let mut data = json!({"holdMode":"hedge_mode","symbolConfigList":[]});
        let verify = |v: &Value| {
            check_leverage(
                Venue::Bitget,
                "ETHUSDT",
                PositionMode::Dual,
                5,
                MarginMode::Isolated,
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
            check_leverage(venue, &name, mode, 5, MarginMode::Isolated, &data)?;
            data[1][field] = json!(4);
            assert!(check_leverage(venue, &name, mode, 5, MarginMode::Isolated, &data).is_err());
            data.as_array_mut().unwrap().pop();
            assert!(check_leverage(venue, &name, mode, 5, MarginMode::Isolated, &data).is_err());
        }
        let data = json!({"holdMode":"hedge_mode","symbolConfigList":[{"symbol":"ETHUSDT","category":"USDT-FUTURES","marginMode":"isolated","leverage":"5"}]});
        check_leverage(
            Venue::Bitget,
            "ETHUSDT",
            mode,
            5,
            MarginMode::Isolated,
            &data,
        )?;
        assert!(
            check_leverage(
                Venue::Bitget,
                "ETHUSDT",
                PositionMode::Single,
                5,
                MarginMode::Isolated,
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
            MarginMode::Isolated,
            &data,
        )?;
        assert!(
            check_leverage(
                Venue::Binance,
                "ETHUSDT",
                mode,
                10,
                MarginMode::Isolated,
                &data
            )
            .is_err()
        );
        Ok(())
    }
}
