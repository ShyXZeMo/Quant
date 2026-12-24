//! Optional per-entry management, qualification and retest rules. These
//! parameters travel with the strategy and are compiled like its main rules.
use super::{
    Formula,
    formula::{Binder, Scope},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Retest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lots: Option<LotRules>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wick_cooldown_bars: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub ema_period: u32,
    pub lookback: u32,
    pub primary: String,
    pub additional: String,
    pub grade: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retest {
    pub confirmation_minutes: u32,
    pub breakout_atr: f64,
    pub rebound_atr: f64,
    pub retest_minutes: u32,
    pub retest_atr: f64,
    pub recovery_atr: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LotRules {
    pub add_scale: f64,
    pub add_interval_minutes: f64,
    pub risk_pct: f64,
    pub lot_risk_fraction: f64,
    pub daily_cut_pct: f64,
    pub daily_lock_pct: f64,
    pub loss_limit: u32,
    pub loss_scale: f64,
    pub partial_pct: f64,
    pub add_partial_pct: f64,
    pub max_hours: f64,
    pub add_max_hours: f64,
}

impl Execution {
    pub(super) fn compile(&self, b: &mut Binder<'_>) -> Result<Option<[Formula; 3]>> {
        if let Some(c) = self.wick_cooldown_bars {
            ensure!(
                c <= 288 && (self.setup.is_some() || self.confirmation.is_some()),
                "异常影线额外禁入需要多周期条件或回调确认，最多 288 根 5 分钟线"
            );
        }
        if let Some(r) = &self.confirmation {
            ensure!(
                (2..=120).contains(&r.confirmation_minutes)
                    && r.retest_minutes <= 120
                    && [r.breakout_atr, r.rebound_atr, r.retest_atr, r.recovery_atr]
                        .iter()
                        .all(|n| (0.0..=50.).contains(n)),
                "回调确认的分钟数或 ATR 倍数无效"
            );
        }
        if let Some(l) = &self.lots {
            ensure!(
                [l.add_scale, l.lot_risk_fraction, l.loss_scale]
                    .iter()
                    .all(|n| (0.001..=1.).contains(n))
                    && (0.0..=43200.).contains(&l.add_interval_minutes)
                    && [l.risk_pct, l.daily_cut_pct]
                        .iter()
                        .all(|n| (0.001..=100.).contains(n))
                    && (0.001..=10000.).contains(&l.daily_lock_pct)
                    && (1..=1000).contains(&l.loss_limit)
                    && [l.partial_pct, l.add_partial_pct]
                        .iter()
                        .all(|n| (0.0..=100.).contains(n))
                    && [l.max_hours, l.add_max_hours]
                        .iter()
                        .all(|n| (0.01..=35040.).contains(n)),
                "分仓比例、预算或期限超出范围"
            );
            ensure!(
                b.config.risk.stop_long.is_some() && b.config.risk.stop_short.is_some(),
                "每笔风险预算需要多空止损"
            );
            ensure!(
                b.config.stages.pilot_pct == 100.
                    && b.config.stages.pullback_pct.is_none()
                    && b.config.stages.reductions.is_empty(),
                "逐笔分仓管理与试仓、回调补仓、通用减仓不能同时启用"
            );
        }
        let Some(s) = &self.setup else {
            return Ok(None);
        };
        ensure!(
            (2..=100).contains(&s.ema_period) && (1..=1440).contains(&s.lookback),
            "多周期 EMA 或回看时间超限"
        );
        ensure!(
            b.config.stages.max_adds == 0 || self.lots.is_some(),
            "多周期加仓需要配置分仓管理"
        );
        b.required_secs = b.required_secs.max(100 * 14400);
        Ok(Some([
            b.formula(&s.primary, Scope::Setup)?,
            b.formula(&s.additional, Scope::Setup)?,
            b.formula(&s.grade, Scope::Setup)?,
        ]))
    }
}
