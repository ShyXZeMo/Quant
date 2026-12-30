//! Check the live account after warm-up. A switch is a single, non-retried
//! setting change, never an order or a recurring part of the trading loop.
use super::{Duration, PositionMode, Runner, sleep};
use crate::exchange::private::confirm_read;
use crate::workbench::consent::{ContractPermit, ModePermit};
use anyhow::{Result, ensure};

impl Runner<'_> {
    async fn flat_mode(&self, capital: f64) -> Result<PositionMode> {
        let snapshot = self.snapshot().await?;
        ensure!(
            snapshot.positions.is_empty() && snapshot.available >= capital,
            "账户资金不足或已有持仓，已停止启动"
        );
        self.peers().await?.available(&snapshot, capital)?;
        PositionMode::from_snapshot(&snapshot.mode)
    }

    pub(in crate::workbench) async fn prepare_settings(
        &self,
        symbol: &str,
        to: PositionMode,
        leverage: u16,
        capital: f64,
    ) -> Result<()> {
        ensure!(
            self.task.preparing(self.db, "checking").await?,
            "任务已停止，取消核对"
        );
        let mut recovery = super::Recovery::new(self.db, self.task, &self.account.exchange);
        let (from, proposal) = recovery
            .prepare("核对账户配置", || async {
                let from = self.flat_mode(capital).await?;
                if let Some(slot) = self.task.isolation.as_deref() {
                    ensure!(
                        self.task.symbol == symbol
                            && slot.mode == to
                            && slot.budget == capital
                            && self.api.margin == crate::exchange::private::MarginMode::Isolated,
                        "逐仓任务预算、合约或持仓模式与授权不符"
                    );
                }
                ensure!(
                    from == to || !self.peers().await?.any(),
                    "其他逐仓任务仍在运行，不能切换账户持仓模式"
                );
                let proposal = self
                    .api
                    .adjustment(&self.account.id, symbol, from, to, leverage)
                    .await?;
                Ok((from, proposal))
            })
            .await?;
        recovery.resume(None, super::recovery::now()).await?;
        let ready = || async {
            ensure!(
                self.task.current(self.db).await?
                    && !self.db.root.join("TRADING_DISABLED").try_exists()?,
                "任务已停止，取消账户设置"
            );
            ensure!(
                self.flat_mode(capital).await? == to,
                "持仓模式已变化，请重新核对"
            );
            self.api
                .verify_flat_orders(&self.peers().await?.symbols)
                .await?;
            ensure!(
                self.task.current(self.db).await?,
                "任务已停止，取消账户设置"
            );
            Ok(())
        };
        if let Some(proposal) = proposal {
            let permit =
                ContractPermit::claim(self.db, self.task, &self.account, &proposal).await?;
            ensure!(
                self.task.preparing(self.db, "adjusting").await?,
                "任务已停止，取消修改"
            );
            if from != to {
                self.prepare_mode(from, to, capital).await?;
            }
            self.api.adjust_contract(permit, ready).await.map_err(|e| {
                anyhow::anyhow!(
                    "交易所设置未核对通过，已停止启动，未下单。部分修改可能已生效，请核对账户。{e}"
                )
            })?;
        }
        self.verify_settings(symbol, to, leverage, capital).await
    }

    // Re-check from the exchange, including identity, not the cached review.
    pub(in crate::workbench) async fn verify_settings(
        &self,
        symbol: &str,
        to: PositionMode,
        leverage: u16,
        capital: f64,
    ) -> Result<()> {
        ensure!(
            self.task.preparing(self.db, "verifying").await?,
            "任务已停止，取消复核"
        );
        let mut recovery = super::Recovery::new(self.db, self.task, &self.account.exchange);
        recovery
            .prepare("交易所设置只读复核", || async {
                ensure!(
                    self.flat_mode(capital).await? == to,
                    "持仓模式已变化，请重新核对"
                );
                self.api
                    .verify_flat_orders(&self.peers().await?.symbols)
                    .await?;
                self.api.verify_leverage(symbol, leverage, to).await?;
                Ok(())
            })
            .await?;
        recovery.resume(None, super::recovery::now()).await?;
        ensure!(
            self.task.preparing(self.db, "verified").await?,
            "任务已停止"
        );
        Ok(())
    }

    async fn prepare_mode(&self, from: PositionMode, to: PositionMode, capital: f64) -> Result<()> {
        confirm_read("mode_prewrite", || async {
            ensure!(
                self.flat_mode(capital).await? == from,
                "持仓模式已变化，请重新核对"
            );
            self.api.verify_flat_orders(&[]).await?;
            if from != to {
                self.api.verify_switch_scope(from).await?;
                ensure!(
                    self.flat_mode(capital).await? == from,
                    "账户持仓模式已变化，请重新核对"
                );
            }
            Ok(())
        })
        .await?;
        if from != to {
            let permit = ModePermit::claim(self.db, self.task, &self.account, from, to).await?;
            ensure!(
                self.task.current(self.db).await?,
                "任务已停止，取消切换持仓模式"
            );
            if let Err(error) = self.api.switch_position_mode(permit).await {
                // The exchange may have applied a write even when the receipt
                // is lost. Refresh for display only and never retry the POST.
                let _ = self.snapshot().await;
                anyhow::bail!("持仓模式切换未确认，已停止启动，请核对交易所设置。{error}");
            }
            self.confirm_mode(to, capital).await.map_err(|error| {
                anyhow::anyhow!("持仓模式可能已变更，已停止启动，请核对交易所账户。{error}")
            })?;
        }
        ensure!(self.task.current(self.db).await?, "任务已停止");
        Ok(())
    }

    async fn confirm_mode(&self, to: PositionMode, capital: f64) -> Result<()> {
        for delay in [0, 250, 500] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            if confirm_read("mode_readback", || async {
                if self.flat_mode(capital).await? != to {
                    return Ok(false);
                }
                self.api.verify_flat_orders(&[]).await?;
                self.api.verify_switch_scope(to).await?;
                Ok(true)
            })
            .await?
            {
                return Ok(());
            }
        }
        anyhow::bail!("交易所回读的持仓模式与策略不一致")
    }
}

#[cfg(test)]
mod tests;
