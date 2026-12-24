//! Optional price-driven modules for staged execution. No training files or profile IDs.
use super::Strategy;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectionFilter {
    Raw,
    Rank,
    Basis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Addition {
    Pilot,
    Standard,
    LowVol,
    FullSize,
    AlertScore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtrExits {
    pub stop: [f64; 2],
    pub take: [f64; 2],
    pub take_multiple: f64,
}

impl AtrExits {
    fn valid(&self) -> bool {
        (0.01..=99.99).contains(&self.take_multiple)
            && [self.stop, self.take]
                .into_iter()
                .all(|[min, max]| min > 0. && min <= max && max < 100.)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adaptive {
    pub reference: String,
    pub filter: DirectionFilter,
    pub flip: f64,
    pub percentile: f64,
    pub basis_flip: f64,
    pub relative_vol: f64,
    pub pullback: bool,
    pub confirm: u32,
    pub scale: bool,
    pub addition: Addition,
    pub harvest: Option<[f64; 2]>,
    pub recovery: Option<f64>,
    pub reductions: Option<[f64; 3]>,
    pub weak: bool,
    pub trail: f64,
    pub tail: bool,
    pub atr_multiple: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reward_risk: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atr_exits: Option<AtrExits>,
    pub stop_pct: Option<f64>,
    pub take_pct: Option<f64>,
    pub fixed_stop: bool,
    pub fixed_take: bool,
}

impl Adaptive {
    pub fn linked(&self) -> bool {
        self.filter == DirectionFilter::Basis || self.pullback || self.scale
    }
    pub(super) fn validate(&self, s: &Strategy) -> Result<()> {
        ensure!(
            !s.hedge && s.execution.is_none() && s.first && s.stages.reductions.is_empty(),
            "联动确认与分级保护使用单向分仓，每个周期只取首次信号，不能叠加其他独立执行规则"
        );
        ensure!(
            matches!(s.period_secs, 300 | 900 | 1800 | 3600),
            "联动分仓需使用 5、15、30 或 60 分钟主周期"
        );
        if self.linked() {
            ensure!(
                self.reference != s.symbol
                    && self.reference.len() <= 32
                    && self
                        .reference
                        .strip_suffix("_USDT")
                        .is_some_and(|base| !base.is_empty()
                            && base
                                .bytes()
                                .all(|x| x.is_ascii_uppercase() || x.is_ascii_digit())),
                "请使用不同于交易合约的 USDT 联动参照"
            );
        }
        ensure!(
            [self.flip, self.percentile, self.basis_flip]
                .iter()
                .all(|x| (0.0..=1.).contains(x))
                && (0.01..=5.).contains(&self.relative_vol)
                && matches!(self.confirm, 0 | 300 | 600),
            "方向修正或预警等待参数越界"
        );
        ensure!(
            self.harvest
                .is_none_or(|v| v.iter().all(|n| (1.0..=200.).contains(n)))
                && self.recovery.is_none_or(|x| (0.01..=0.99).contains(&x))
                && self
                    .reductions
                    .is_none_or(|[a, b, c]| a >= 1. && a < b && b < c && c <= 100.)
                && (0.01..=3.).contains(&self.trail),
            "分级保护参数越界，请核对目标、风险分和累计减仓比例"
        );
        ensure!(
            (0.01..=99.99).contains(&self.atr_multiple)
                && match (&self.atr_exits, self.reward_risk) {
                    (Some(bands), None) => bands.valid(),
                    (None, Some(reward)) => (0.01..=99.99).contains(&reward),
                    _ => false,
                }
                && [self.stop_pct, self.take_pct]
                    .into_iter()
                    .flatten()
                    .all(|x| x > 0. && x < 100.)
                && (!self.fixed_stop || self.stop_pct.is_some())
                && (!self.fixed_take || self.take_pct.is_some()),
            "联动分仓止盈或止损参数无效"
        );
        Ok(())
    }

    /// Original thresholds are measured against the ATR at signal time.
    pub fn distances(&self, atr: f64, price: f64) -> Option<(f64, f64)> {
        let apply = |base: f64, cap: Option<f64>, fixed: bool| {
            cap.map_or(base, |v| if fixed { v } else { v.min(base) })
        };
        if !atr.is_finite() || atr <= 0. || !price.is_finite() || price <= 0. {
            return None;
        }
        let raw_stop = 100. * atr * self.atr_multiple / price;
        let banded = self.atr_exits.as_ref();
        let stop = apply(
            banded.map_or(raw_stop, |a| raw_stop.clamp(a.stop[0], a.stop[1])),
            self.stop_pct,
            self.fixed_stop,
        );
        let target = match banded {
            Some(a) => (100. * atr * a.take_multiple / price).clamp(a.take[0], a.take[1]),
            None => stop * self.reward_risk?,
        };
        let take = apply(target, self.take_pct, self.fixed_take);
        (stop > 0. && stop < 100. && take > 0. && take < 100.).then_some((stop, take))
    }
}
