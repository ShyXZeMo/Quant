//! Versioned, self-contained strategy snapshots. No mutable library pointers at run time.
use super::Indicator;
use serde::{Deserialize, Serialize};

pub const STRATEGY_FORMAT: &str = "quantxzemo.strategy.v1";
fn one() -> f64 {
    1.
}
fn once() -> u32 {
    1
}
fn full() -> f64 {
    100.
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Strategy {
    pub format: String,
    pub id: String,
    pub name: String,
    pub symbol: String,
    pub period_secs: u32,
    pub timing: Timing,
    #[serde(default)]
    pub warmup: usize,
    #[serde(default)]
    pub clean_warmup: usize,
    #[serde(default)]
    pub first: bool,
    #[serde(default)]
    pub hedge: bool,
    #[serde(default = "once")]
    pub confirm_samples: u32,
    #[serde(default)]
    pub indicators: Vec<Indicator>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Reference>,
    pub groups: Groups,
    pub leverage: u16,
    pub sizing: Sizing,
    pub risk: Risk,
    #[serde(default)]
    pub stages: Stages,
    #[serde(default)]
    pub model: Option<Model>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<super::Scores>,
    #[serde(default)]
    pub events: Option<EventPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<super::Execution>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub percentage_budget: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibrated: Option<Box<super::layers::Binding>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Timing {
    Intrabar,
    Close,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Groups {
    pub market: Group,
    pub long: Group,
    pub short: Group,
    pub exit_long: Group,
    pub exit_short: Group,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub mode: Mode,
    #[serde(default = "one")]
    pub threshold: f64,
    pub rows: Vec<Row>,
}
impl Default for Group {
    fn default() -> Self {
        Self {
            mode: Mode::All,
            threshold: 1.,
            rows: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    All,
    Any,
    Count,
    Score,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Group>,
    #[serde(default = "one")]
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum Sizing {
    Fixed {
        notional_usdt: f64,
    },
    Lots {
        lots: i64,
    },
    Ratio {
        pct: f64,
    },
    Margin {
        pct: f64,
    },
    Expression {
        expression: String,
    },
    /// Percentage of the assigned starting capital used for initial margin.
    Principal {
        expression: String,
    },
    /// Percentage of current marked equity used for initial margin.
    Equity {
        expression: String,
    },
    LotFormula {
        expression: String,
    },
    NotionalFormula {
        expression: String,
    },
    Loss {
        max_loss_pct: f64,
    },
    Kelly {
        fraction: f64,
        win_rate_pct: f64,
        reward_risk: f64,
    },
    Settled {
        fraction: f64,
        min_trades: usize,
    },
    Historical {
        fraction: f64,
        min_trades: usize,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Risk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_notional_usdt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_share_pct: Option<f64>,
    pub stop_long: Option<String>,
    pub stop_short: Option<String>,
    pub take_long: Option<String>,
    pub take_short: Option<String>,
    pub trailing: Option<Trailing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breakeven_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trailing_points_pct: Option<f64>,
    pub wick: Option<String>,
    pub tighten: Vec<Tighten>,
    pub exit_on_opposite: bool,
    pub max_holding_secs: Option<u32>,
    pub daily_loss_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance: Option<Performance>,
    pub loss_limit: Option<u32>,
    pub cooldown_secs: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trailing {
    pub activation: String,
    pub giveback: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tighten {
    pub when: String,
    pub limit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stages {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<Box<crate::learning::Components>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<super::Adaptive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_risk_usdt: Option<f64>,
    #[serde(default = "full")]
    pub pilot_pct: f64,
    #[serde(default)]
    pub max_adds: u16,
    #[serde(default)]
    pub pullback_pct: Option<f64>,
    /// Optional second threshold, always relative to the actual pilot fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_pullback_pct: Option<f64>,
    #[serde(default)]
    pub add_delay_secs: u32,
    #[serde(default)]
    pub reductions: Vec<Reduction>,
}

impl Default for Stages {
    fn default() -> Self {
        Self {
            adaptive: None,
            components: None,
            reserve_risk_usdt: None,
            pilot_pct: 100.,
            max_adds: 0,
            pullback_pct: None,
            deep_pullback_pct: None,
            add_delay_secs: 0,
            reductions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reduction {
    pub when: String,
    pub pct: f64,
}

/// An independent, lagged market. Its clock is separate from the traded symbol.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub id: String,
    pub interval_secs: u32,
    #[serde(default)]
    pub delay_secs: u32,
    pub max_age_secs: u32,
    #[serde(default = "once")]
    pub min_bars: u32,
}

impl Reference {
    pub fn available_at(&self, b: crate::domain::Bar) -> i64 {
        b.visible().max(b.ts + i64::from(self.delay_secs))
    }
}

/// A frozen linear feature model, optionally with a logistic link.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub version: String,
    pub trained_until: i64,
    pub bias: f64,
    pub features: Vec<Feature>,
    #[serde(default)]
    pub logistic: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    pub formula: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factors: Option<super::events::FactorTape>,
    pub sources: Vec<String>,
    pub max_age_secs: u32,
    #[serde(default)]
    pub require_fresh: bool,
    #[serde(default)]
    pub freeze_secs: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Warn,
    Pause,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Performance {
    pub decay_window: usize,
    pub loss_streak: u32,
    pub daily_loss_fraction: f64,
    pub drawdown_fraction: f64,
    pub decay_action: Response,
    pub streak_action: Response,
}
impl Default for Performance {
    fn default() -> Self {
        Self {
            decay_window: 20,
            loss_streak: 3,
            daily_loss_fraction: 0.02,
            drawdown_fraction: 0.05,
            decay_action: Response::Pause,
            streak_action: Response::Pause,
        }
    }
}

impl Strategy {
    pub(crate) fn cross_market(&self) -> Option<(&str, bool)> {
        let linked = self.stages.adaptive.as_ref().filter(|v| v.linked());
        let filter = self.stages.components.as_ref().map(|v| &v.screen);
        let symbol = filter
            .and_then(|v| v.reference.as_deref())
            .or_else(|| linked.map(|v| v.reference.as_str()))?;
        let spot = linked.is_some_and(|v| v.filter == super::DirectionFilter::Basis)
            || filter.is_some_and(|v| v.basis.is_some());
        Some((symbol, spot))
    }
}
