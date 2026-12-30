//! Only a previously reviewed, single-use permit can reach a contract POST.
//! A lost acknowledgement is never retried. Only signed reads are retried.
use super::{
    Adjustment, Client, Level, MarginMode, PositionMode, Result, Venue, amount, ensure, verify,
};
use crate::workbench::consent::ContractPermit;
use anyhow::Context;
use serde_json::{Value, json};
use tokio::time::{Duration, sleep};

impl Client {
    async fn read_after(&self, p: &Adjustment, margin_only: bool) -> Result<Vec<Level>> {
        for delay in [0, 250, 600] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            let levels = crate::exchange::private::confirm_read("contract_readback", || {
                self.contract_levels(&p.symbol, p.to)
            })
            .await?;
            if margin_only {
                if !levels.is_empty() && levels.iter().all(|l| l.margin == p.margin) {
                    return Ok(levels);
                }
            } else if verify(self.venue, &p.symbol, Some(p.margin), p.leverage, &levels).is_ok() {
                return Ok(levels);
            }
        }
        anyhow::bail!("交易所回读与目标保证金或杠杆不一致")
    }

    async fn set_margin(&self, name: &str, p: &Adjustment) -> Result<()> {
        let margin = p.margin;
        let ok = match self.venue {
            Venue::Gate => {
                let body = json!({"contract":name,"mode":margin.trade_code().to_uppercase()});
                // Gate uses different routes AND receipt shapes. Use the mode
                // verified after any position switch, never the preflight mode.
                let route = match p.to {
                    PositionMode::Dual => "/api/v4/futures/usdt/dual_comp/positions/cross_mode",
                    PositionMode::Single => "/api/v4/futures/usdt/positions/cross_mode",
                };
                let r = self.call(route, "", Some(&body)).await?;
                let matches = |row: &Value| {
                    row["contract"] == name
                        && row
                            .get("pos_margin_mode")
                            .is_none_or(|m| MarginMode::parse(m).ok() == Some(margin))
                };
                match p.to {
                    PositionMode::Single => matches(&r),
                    PositionMode::Dual => r.as_array().is_some_and(|rows| {
                        (1..=2).contains(&rows.len()) && rows.iter().all(matches)
                    }),
                }
            }
            Venue::Binance => {
                let body = json!({"symbol":name,"marginType":margin.code().to_uppercase()});
                let r = self.call("/fapi/v1/marginType", "", Some(&body)).await?;
                r["code"] == 200
            }
            _ => anyhow::bail!("不支持修改此交易所的独立合约保证金模式"),
        };
        ensure!(ok, "未收到预期的合约保证金回执");
        Ok(())
    }

    async fn set_leverage(&self, name: &str, p: &Adjustment, leg: usize) -> Result<()> {
        let leverage = p.leverage.to_string();
        let ok = match self.venue {
            Venue::Gate => {
                // Regular hedge mode has one target per contract. Split-mode
                // dual_side parameters must not be sent on this route.
                let (path, query) = match p.to {
                    PositionMode::Dual => (
                        format!("/api/v4/futures/usdt/dual_comp/positions/{name}/leverage"),
                        match p.margin {
                            MarginMode::Crossed => {
                                format!("leverage=0&cross_leverage_limit={leverage}")
                            }
                            MarginMode::Isolated => format!("leverage={leverage}"),
                        },
                    ),
                    PositionMode::Single => (
                        format!("/api/v4/futures/usdt/positions/{name}/set_leverage"),
                        format!("leverage={leverage}&margin_mode={}", p.margin.trade_code()),
                    ),
                };
                let r = self
                    .call(&path, &query, Some(&Value::Null))
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "Gate {name} {}{}目标 {leverage} 倍。{e}",
                            if p.to == PositionMode::Dual {
                                "双向"
                            } else {
                                "单向"
                            },
                            p.margin.label()
                        )
                    })?;
                match p.to {
                    PositionMode::Single => r["contract"] == name,
                    PositionMode::Dual => r.as_array().is_some_and(|rows| {
                        (1..=2).contains(&rows.len())
                            && rows.iter().all(|row| row["contract"] == name)
                    }),
                }
            }
            Venue::Binance => {
                let body = json!({"symbol":name,"leverage":leverage});
                let r = self.call("/fapi/v1/leverage", "", Some(&body)).await?;
                r["symbol"] == name && amount(&r["leverage"])? == f64::from(p.leverage)
            }
            Venue::Okx => {
                let mut body =
                    json!({"instId":name,"mgnMode":p.margin.trade_code(),"lever":leverage});
                if p.margin == MarginMode::Isolated && p.to == PositionMode::Dual {
                    body["posSide"] = json!(if leg == 0 { "long" } else { "short" });
                }
                let r = self
                    .call("/api/v5/account/set-leverage", "", Some(&body))
                    .await?;
                let row = r
                    .as_array()
                    .filter(|v| v.len() == 1)
                    .context("OKX 杠杆回执不完整")?
                    .first()
                    .unwrap();
                row["instId"] == name
                    && row["mgnMode"] == body["mgnMode"]
                    && amount(&row["lever"])? == f64::from(p.leverage)
                    && (body["posSide"].is_null() || row["posSide"] == body["posSide"])
            }
            Venue::Bitget => anyhow::bail!("Bitget 需要统一账户设置"),
        };
        ensure!(ok, "未收到匹配的合约杠杆回执");
        Ok(())
    }

    pub(crate) async fn adjust_contract<F: Future<Output = Result<()>> + Send>(
        &self,
        permit: ContractPermit,
        ready: impl Fn() -> F + Sync,
    ) -> Result<()> {
        let p = permit.take();
        let name = self.venue.contract(&p.symbol)?;
        let check = || async {
            crate::exchange::private::confirm_read("contract_guard", &ready).await?;
            ensure!(self.can_dispatch(), "当前任务缺少交易所执行授权");
            Ok::<_, anyhow::Error>(())
        };
        check().await?;
        let mut levels = crate::exchange::private::confirm_read("contract_prewrite", || {
            self.contract_levels(&p.symbol, p.to)
        })
        .await?;
        super::check_tier(&name, p.leverage, &levels)?;
        if p.from == p.to {
            ensure!(levels == p.current, "账户设置在确认后发生变化，请重新核对");
        }
        if self.venue == Venue::Bitget {
            self.configure_bitget(&p.symbol, p.leverage, p.to, check)
                .await?;
        } else {
            if levels.iter().any(|l| l.margin != p.margin) {
                check().await?;
                self.set_margin(&name, &p).await?;
                levels = self.read_after(&p, true).await?;
                super::check_tier(&name, p.leverage, &levels)?;
            }
            // Gate changes the contract once, even when the dual position
            // endpoint returned two stale pre-write rows. Always read both
            // sides back and refuse to activate on a partial result.
            for (leg, l) in levels.iter().enumerate() {
                if l.leverage != f64::from(p.leverage) {
                    check().await?;
                    self.set_leverage(&name, &p, leg).await?;
                    if self.venue == Venue::Gate {
                        break;
                    }
                }
            }
            self.read_after(&p, false).await?;
        }
        crate::exchange::private::confirm_read("contract_final", ready).await
    }
}
