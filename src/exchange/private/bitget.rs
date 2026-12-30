//! Bitget UTA margin belongs to a contract, independently of one-way/hedge
//! mode. Never change account type, position mode, collateral or transfers.
use super::{Client, MarginMode, PositionMode, Venue, amount, settings::Level};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::time::{Duration, sleep};

pub(super) struct Target<'a> {
    pub name: &'a str,
    pub margin: MarginMode,
    pub mode: PositionMode,
    pub leverage: u16,
}

pub(super) fn levels(
    name: &str,
    margin: MarginMode,
    mode: PositionMode,
    data: &Value,
) -> Result<Vec<Level>> {
    // A contract setting cannot enable cross trading on an isolated-only
    // account. Never switch account level or write during a migration.
    ensure!(
        !matches!(
            data["accountMode"].as_str(),
            Some("upgrading" | "switching")
        ),
        "Bitget 账户模式正在切换，完成后再运行"
    );
    ensure!(
        margin != MarginMode::Crossed || data["accountLevel"] != "isolated",
        "Bitget 当前为现货＋逐仓账户，不支持合约全仓。请在策略工作台选择逐仓或换用支持全仓的账户"
    );
    ensure!(
        data["holdMode"]
            == if mode == PositionMode::Dual {
                "hedge_mode"
            } else {
                "one_way_mode"
            },
        "Bitget 单双向持仓模式变化，未自动切换持仓模式"
    );
    let rows = data["symbolConfigList"]
        .as_array()
        .context("Bitget 未提供合约设置列表，无法核对保证金模式")?;
    ensure!(
        rows.iter().all(|row| ["category", "symbol"]
            .iter()
            .all(|field| { row[*field].as_str().is_some_and(|s| !s.trim().is_empty()) })),
        "Bitget 合约设置缺少产品类型或交易对，无法安全自动调整"
    );
    let mut selected = None;
    let mut other = None;
    for row in rows
        .iter()
        .filter(|r| r["category"] == "USDT-FUTURES" && r["symbol"] == name)
    {
        let value = MarginMode::parse(&row["marginMode"])?;
        let unique = if value == margin {
            selected.replace(row).is_none()
        } else {
            other.replace(row).is_none()
        };
        ensure!(unique, "Bitget {name} 返回多条相同模式的配置，请核对交易所");
    }
    let Some(row) = selected.or(other) else {
        return Ok(Vec::new());
    };
    let margin = MarginMode::parse(&row["marginMode"])?;
    let levels = row["leverage"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(&row["leverage"]), Vec::as_slice);
    ensure!(
        levels.len() == 1 || (mode == PositionMode::Dual && levels.len() == 2),
        "Bitget {name} 杠杆设置不完整"
    );
    levels
        .iter()
        .map(|value| {
            let leverage = amount(value).with_context(|| format!("Bitget {name} 杠杆无法核验"))?;
            ensure!(leverage > 0., "Bitget {name} 杠杆无效");
            Ok(Level {
                margin,
                leverage,
                leverage_max: None,
            })
        })
        .collect()
}
impl Target<'_> {
    fn verify(&self, data: &Value) -> Result<()> {
        super::settings::verify(
            Venue::Bitget,
            self.name,
            Some(self.margin),
            self.leverage,
            &levels(self.name, self.margin, self.mode, data)?,
        )
    }

    /// The only retry is a read of the updated settings. A timed out POST
    /// might already have taken effect. Repeating it could undo a later edit.
    async fn apply<R, W>(&self, read: impl Fn() -> R, update: impl Fn(Value) -> W) -> Result<bool>
    where
        R: Future<Output = Result<Value>>,
        W: Future<Output = Result<()>>,
    {
        let changes = self.changes(&super::confirm_read("bitget_prewrite", &read).await?)?;
        if changes.is_empty() {
            return Ok(false);
        }
        for change in changes {
            if let Err(error) = update(change).await {
                bail!(
                    "Bitget {} {} {} 倍设置未完成（{error}）。请复核交易所设置，未下单",
                    self.name,
                    self.margin.label(),
                    self.leverage
                );
            }
        }
        let mut delays = [250, 600].into_iter();
        loop {
            let data = super::confirm_read("bitget_readback", &read)
                .await
                .context("Bitget 设置后未取得账户回执，请核对合约设置，未下单")?;
            // Propagation lag can produce a matching contract with old
            // levels. A rejected read must not be treated as propagation.
            let Err(err) = self.verify(&data) else {
                return Ok(true);
            };
            let Some(delay) = delays.next() else {
                bail!("{err}。自动设置后复核未通过，未下单");
            };
            sleep(Duration::from_millis(delay)).await;
        }
    }
    fn changes(&self, data: &Value) -> Result<Vec<Value>> {
        let levels = levels(self.name, self.margin, self.mode, data)?;
        if !levels.is_empty()
            && levels
                .iter()
                .all(|l| l.margin == self.margin && l.leverage == f64::from(self.leverage))
        {
            return Ok(Vec::new());
        }
        let base = json!({"category":"USDT-FUTURES","symbol":self.name,"leverage":self.leverage.to_string(),"marginMode":self.margin.code()});
        if self.margin == MarginMode::Crossed {
            return Ok(vec![base]);
        }
        // UTA requires an explicit side for isolated margin. Use the same
        // leverage on both sides; a hedge can open in either direction.
        let sides = if self.mode == PositionMode::Dual {
            &["long", "short"][..]
        } else {
            &["long"][..]
        };
        Ok(sides
            .iter()
            .map(|side| {
                let mut body = base.clone();
                body["posSide"] = json!(side);
                body
            })
            .collect())
    }
}

impl Client {
    /// Only called by the armed worker during startup, after the market and
    /// account are ready. No writes on save, preview, verification or signals.
    pub(super) async fn configure_bitget<F: Future<Output = Result<()>> + Send>(
        &self,
        symbol: &str,
        leverage: u16,
        mode: PositionMode,
        before_write: impl Fn() -> F,
    ) -> Result<bool> {
        if self.venue != Venue::Bitget {
            return Ok(false);
        }
        ensure!(self.can_dispatch(), "没有本次任务的账户执行授权");
        let name = self.venue.contract(symbol)?;
        let target = Target {
            name: &name,
            margin: self.margin,
            mode,
            leverage,
        };
        let read = || self.get("/api/v3/account/settings", "");
        let update = |change: Value| {
            let before_write = &before_write;
            async move {
                before_write().await?;
                ensure!(self.can_dispatch(), "授权失效，已停止更新保证金设置");
                self.call("/api/v3/account/set-leverage", "", Some(&change))
                    .await
                    .and_then(|r| {
                        ensure!(r == "success", "Bitget 杠杆回执不匹配");
                        Ok(())
                    })
                    .map_err(|e| {
                        anyhow::anyhow!("交易所未确认，请核对统一账户管理读写权限及合约设置（{e}）")
                    })
            }
        };
        target.apply(read, update).await
    }
}

#[cfg(test)]
mod tests;
