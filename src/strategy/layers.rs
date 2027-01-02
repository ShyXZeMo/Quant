//! Time-stamped external decisions, with all model-specific rules in the private profile.
//! No paths, scripts, weights or defaults for an individual trading strategy.
mod principal;
mod rules;
pub(crate) use principal::Sizing;
pub use principal::{LotRounding, NotionalLimit, Principal};
pub(crate) use rules::{Choices, Rules};

use crate::{
    config::Simulation,
    domain::{Instrument, valid_id, valid_name},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::market::policy::Runtime>,
    pub policy: Policy,
    pub until: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub execution_modules: Policy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Compiled from the shared position mode. Omit false to preserve existing snapshots.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hedge: bool,
    pub context: Market,
    pub calibrated: Source,
    pub allocation: Allocation,
    pub risk: Limits,
    pub protection: Protection,
    pub costs: Costs,
    pub entry_rules: Vec<Rule>,
    pub pullback_rules: Vec<Rule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Market {
    pub contract: String,
    pub venue: String,
    pub interval: u32,
    #[serde(default)]
    pub cap: f64,
    pub leverage: u16,
    pub tick_size: f64,
    pub lot_size: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub archive: String,
    pub start: i64,
    pub until: i64,
    pub inputs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Costs {
    pub simulation: Simulation,
    pub limit_buffer_bps: f64,
    pub fill_window_secs: u32,
    pub allow_open_fallback: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    /// Optional. Without this module both the serialized profile and sizing
    /// operations retain their previous meaning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<Principal>,
    pub pilot: f64,
    pub pilot_risk_share: f64,
    pub pullback: f64,
    pub deep_pullback: Option<f64>,
    pub delay_secs: u32,
    pub lookback_secs: u32,
    pub budget: f64,
    pub risk_pct: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub daily_losses: u32,
    pub price_pad: f64,
    pub room_pad: f64,
    pub stop_atr: f64,
    pub stop_min: f64,
    pub stop_max: f64,
    pub pilot_buffer: f64,
    pub add_buffer: f64,
    pub min_loss_per_unit: f64,
    pub max_basis: f64,
    pub min_stop_gap: f64,
    pub min_atr_gap: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protection {
    pub pilot_bps: f64,
    pub add_bps: f64,
    pub deep_bps: f64,
    pub min_net_bps: f64,
    pub pilot_net: f64,
    pub relax_secs: u32,
    pub added_net: f64,
    pub defer: Option<Deferral>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deferral {
    pub lower_bps: f64,
    pub upper_bps: f64,
    pub target_bps: f64,
    pub adverse_bps: f64,
    pub max_secs: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub tag: String,
    pub when: String,
    #[serde(default)]
    pub set: Changes,
    /// Optional assignments evaluated at the same instant as the condition.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub compute: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Changes {
    pub plan_share: Option<f64>,
    pub pilot_lots: Option<u32>,
    pub pullback: Option<f64>,
    pub add_lots: Option<u32>,
    pub add_multiple: Option<f64>,
    pub add_scale: Option<f64>,
    pub deep_lots: Option<u32>,
    pub pilot_bps: Option<f64>,
    pub add_bps: Option<f64>,
    pub deep_bps: Option<f64>,
}

impl Market {
    pub fn instrument(&self) -> Instrument {
        Instrument {
            exchange: self.venue.clone(),
            symbol: self.contract.clone(),
            tick_size: self.tick_size,
            lot_size: self.lot_size,
            contract_size: 1.,
        }
    }
}

impl Profile {
    // Source accompanies the editable archive, never the executable policy.
    pub(crate) fn from_editable(value: &serde_json::Value) -> Result<Self> {
        let mut value = value.clone();
        if let Some(code) = value.as_object_mut().and_then(|o| o.remove("qxs")) {
            ensure!(
                code.as_str().is_some_and(|s| s.len() <= 262144),
                "归档源码无效"
            );
        }
        crate::domain::decode(&serde_json::to_vec(&value)?)
    }
    /// Workbench exports use the regular envelope. Local producers can emit
    /// the profile directly. Never deserialize an executable extension.
    pub fn from_document(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Export {
            format: String,
            profile: serde_json::Value,
        }
        let value: serde_json::Value = crate::domain::decode(bytes)?;
        if value.get("format").is_some() {
            let doc: Export = crate::domain::decode(bytes)?;
            ensure!(
                doc.format == "gatequant.profile.v1",
                "未知的校准策略封装格式"
            );
            Self::from_editable(&doc.profile)
        } else {
            Self::from_editable(&value)
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.id)
                && self.id.len() <= 48
                && valid_name(&self.name)
                && self.name.chars().count() <= 64,
            "请核对策略 ID 和名称"
        );
        self.execution_modules.compile().map(|_| ())
    }
}
fn fraction(n: f64) -> bool {
    n > 0. && n <= 1.
}
fn bps(n: f64) -> bool {
    (0.0..10_000.).contains(&n)
}

impl Policy {
    pub(crate) fn compile(&self) -> Result<Rules> {
        self.compile_for(true)
    }
    /// Only archived decisions need to lie on the selected execution grid.
    /// A running cursor has already verified the source on its original grid.
    pub(crate) fn compile_for(&self, replay: bool) -> Result<Rules> {
        let m = &self.context;
        m.instrument().validate()?;
        self.sizing()?;
        ensure!(
            (1..=86400).contains(&m.interval) && (1..=1000).contains(&m.leverage),
            "请检查行情周期、杠杆和名义金额上限"
        );
        let s = &self.calibrated;
        let step = i64::from(m.interval);
        ensure!(
            s.archive.len() == 64
                && s.archive
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                && s.start > 0
                && s.until > s.start
                && s.until <= 8_000_000_000
                && (!replay || (s.start % step == 0 && s.until % step == 0)),
            "校准归档指纹或时间范围无效"
        );
        let costs = &self.costs;
        costs.simulation.validate()?;
        ensure!(
            costs.simulation.max_fill_lots.is_none()
                && costs.simulation.spread_bps * 0.5 + costs.simulation.slippage_bps < 10_000.
                && bps(costs.limit_buffer_bps)
                && (1..=86400).contains(&costs.fill_window_secs),
            "请检查逐笔成交窗口和限价穿透幅度，不支持截断成交"
        );
        let a = &self.allocation;
        ensure!(
            (0.0..=100.).contains(&a.pilot)
                && a.pilot > 0.
                && fraction(a.pilot_risk_share)
                && fraction(a.pullback)
                && a.deep_pullback
                    .is_none_or(|v| fraction(v) && v > a.pullback)
                && a.delay_secs > 0
                && a.lookback_secs > 0
                && (1e-8..=1e12).contains(&a.budget)
                && (1e-8..=100.).contains(&a.risk_pct),
            "分仓参数无效，第二次回撤须大于第一次，风险预算和等待时间须为正"
        );
        let r = &self.risk;
        ensure!(
            r.daily_losses <= 100_000
                && [
                    r.price_pad,
                    r.room_pad,
                    r.pilot_buffer,
                    r.add_buffer,
                    r.min_stop_gap
                ]
                .into_iter()
                .all(|v| (0.0..1.).contains(&v))
                && (0.0..=10000.).contains(&r.min_atr_gap)
                && (0.0..=10000.).contains(&r.stop_atr)
                && fraction(r.stop_min)
                && fraction(r.stop_max)
                && r.stop_min <= r.stop_max
                && fraction(r.max_basis)
                && (1e-12..=1e12).contains(&r.min_loss_per_unit),
            "请核对风险距离、资金缓冲和单日限制"
        );
        let p = &self.protection;
        ensure!(
            [p.pilot_bps, p.add_bps, p.deep_bps, p.min_net_bps]
                .into_iter()
                .all(bps)
                && [p.pilot_net, p.added_net]
                    .into_iter()
                    .all(|v| (0.0..=1e12).contains(&v)),
            "净收益保护目标超出范围"
        );
        if let Some(d) = &p.defer {
            ensure!(
                d.lower_bps <= d.upper_bps
                    && d.lower_bps >= -10_000.
                    && d.upper_bps <= 10_000.
                    && bps(d.target_bps)
                    && bps(d.adverse_bps)
                    && d.adverse_bps > 0.
                    && d.max_secs > 0,
                "延迟退出范围无效"
            );
        }
        Rules::compile(self)
    }
}
