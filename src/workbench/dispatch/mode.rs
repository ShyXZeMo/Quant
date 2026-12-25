//! Check the live account after warm-up. A switch is a single, non-retried
//! setting change, never an order or a recurring part of the trading loop.
use super::{Duration, PositionMode, Runner, sleep};
use crate::workbench::consent::ModePermit;
use anyhow::{Result, ensure};

impl Runner<'_> {
    async fn flat_mode(&self, capital: f64) -> Result<PositionMode> {
        let snapshot = self.snapshot().await?;
        ensure!(
            snapshot.positions.is_empty() && snapshot.available >= capital,
            "账户资金不足或已有持仓，已停止启动"
        );
        PositionMode::from_snapshot(&snapshot.mode)
    }

    pub(super) async fn prepare_mode(&self, to: PositionMode, capital: f64) -> Result<()> {
        let from = self.flat_mode(capital).await?;
        self.api.verify_flat_orders().await?;
        if from != to {
            self.api.verify_switch_scope(from).await?;
            ensure!(
                self.flat_mode(capital).await? == from,
                "账户持仓模式已变化，请重新核对"
            );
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
            if self.flat_mode(capital).await? == to {
                self.api.verify_flat_orders().await?;
                return self.api.verify_switch_scope(to).await;
            }
        }
        anyhow::bail!("交易所回读的持仓模式与策略不一致")
    }
}

#[cfg(test)]
mod tests;
