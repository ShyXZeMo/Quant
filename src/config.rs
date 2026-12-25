//! Standalone replay inputs. Full inputs are snapshotted before a job enters the queue.
use crate::{
    backtest::Basis,
    domain::Instrument,
    market::Dataset,
    strategy::Sizing,
    strategy::{Plan, Strategy},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const JOB_FORMAT: &str = "quantxzemo.job.v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub format: String,
    pub instrument: Instrument,
    pub strategy: Strategy,
    pub simulation: Simulation,
    pub data: Dataset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<Basis>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Simulation {
    pub capital: f64,
    pub fee_bps: f64,
    pub slippage_bps: f64,
    pub spread_bps: f64,
    pub maintenance_bps: f64,
    #[serde(default)]
    pub max_fill_lots: Option<i64>,
    #[serde(default)]
    pub latency_secs: u32,
}

impl Simulation {
    pub fn validate(&self) -> Result<()> {
        ensure!((1e-8..=1e12).contains(&self.capital), "初始资金超限");
        ensure!(
            [
                self.fee_bps,
                self.slippage_bps,
                self.spread_bps,
                self.maintenance_bps
            ]
            .into_iter()
            .all(|v| (0.0..=5000.).contains(&v))
                && self.slippage_bps + self.spread_bps * 0.5 < 10000.,
            "手续费、滑点、价差或维持保证金率超限"
        );
        ensure!(
            self.max_fill_lots.is_none_or(|l| l > 0) && self.latency_secs <= 86400,
            "单次成交手数或延迟无效"
        );
        Ok(())
    }
    pub fn fee(&self) -> f64 {
        self.fee_bps / 10000.
    }
    pub fn friction(&self) -> f64 {
        (self.slippage_bps + self.spread_bps * 0.5) / 10000.
    }
}

impl Job {
    /// Version the decision inputs, not unrelated desktop releases. Old ordinary
    /// strategies retain their original checkpoint and ledger identifiers.
    pub(crate) fn decision_version(&self) -> Result<String> {
        if self.strategy.stages.adaptive.is_some() || self.strategy.stages.components.is_some() {
            return crate::domain::fingerprint(&(
                "0.3.2",
                &self.basis,
                self.data.trade_from,
                &self.data.warmup_5m,
            ));
        }
        if self.strategy.stages.reserve_risk_usdt.is_some()
            || self.strategy.risk.breakeven_pct.is_some()
            || self.strategy.risk.trailing_points_pct.is_some()
            || self
                .strategy
                .events
                .as_ref()
                .is_some_and(|p| p.factors.is_some())
            || self.strategy.risk.performance.is_some()
            || self.strategy.execution.is_some()
            || self.strategy.scores.is_some()
            || self.data.trade_from.is_some()
            || self.strategy.percentage_budget
        {
            return crate::domain::fingerprint(&(
                "0.3.0",
                &self.basis,
                self.data.trade_from,
                &self.data.warmup_5m,
            ));
        }
        if self.basis.is_none() && self.strategy.model.is_none() {
            Ok("0.1.0".to_owned())
        } else {
            crate::domain::fingerprint(&("0.2.0", &self.basis))
        }
    }

    pub fn compile(&self) -> Result<Plan> {
        ensure!(self.format == JOB_FORMAT, "未知任务格式 {}", self.format);
        self.instrument.validate()?;
        ensure!(
            self.instrument.symbol == self.strategy.symbol,
            "合约与策略不一致"
        );
        self.simulation.validate()?;
        let plan = Plan::compile(&self.strategy)?;
        self.data.validate(&plan)?;
        match (&self.strategy.sizing, &self.basis) {
            (Sizing::Historical { min_trades, .. } | Sizing::Settled { min_trades, .. }, basis) => {
                let history = basis
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("请先选择已完成的同策略回测作为凯利样本"))?;
                history.validate(self, *min_trades)?;
            }
            (_, Some(_)) => anyhow::bail!("当前仓位算法无需回测样本，请解除关联"),
            _ => {}
        }
        Ok(plan)
    }
}
