//! Boundary between the decision engine and an execution venue.
use crate::domain::Side;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Open,
    Add,
    Reduce,
    Close,
}
impl Action {
    pub fn increase(self) -> bool {
        matches!(self, Self::Open | Self::Add)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Signal,
    Pullback,
    Rule,
    Opposite,
    Stop,
    Target,
    Trail,
    MaxAge,
    Reduction,
    NetTarget,
    Tail,
    Weak,
    Recovery,
    Maintenance,
}

/// Each side can have one resting order. Partial fills keep the same ID.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Order {
    pub id: u64,
    pub signal_at: i64,
    pub visible_at: i64,
    pub action: Action,
    pub side: Side,
    pub reason: Reason,
    pub lots: i64,
    pub filled: i64,
    pub budget_lots: i64,
    pub stop_pct: Option<f64>,
    pub take_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<super::adaptive::Intent>,
}

impl Order {
    pub fn remaining(&self) -> i64 {
        self.lots - self.filled
    }
    pub fn buy(&self) -> bool {
        (self.side == Side::Long) == self.action.increase()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub order_id: u64,
    pub at: i64,
    pub visible_at: i64,
    pub lots: i64,
    pub price: f64,
    pub fee: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Fill {
    pub order_id: u64,
    pub signal_at: i64,
    pub at: i64,
    pub visible_at: i64,
    pub action: Action,
    pub side: Side,
    pub reason: Reason,
    pub lots: i64,
    pub remaining: i64,
    pub units: f64,
    pub price: f64,
    pub fee: f64,
    pub realized: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_net: Option<f64>,
    pub cash: f64,
}

/// The historical Kelly share before leverage, stops and contract rounding.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct KellyEstimate {
    pub closed: u64,
    pub share: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Signal {
    pub ts: i64,
    pub visible_at: i64,
    pub side: Side,
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<KellyEstimate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Equity {
    pub ts: i64,
    pub visible_at: i64,
    pub close: f64,
    pub mark: f64,
    pub cash: f64,
    pub equity: f64,
    pub drawdown_pct: f64,
    pub long_lots: i64,
    pub short_lots: i64,
}

/// Same-timestamp priority: existing fills, funding, protection, then fresh risk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Step {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_ms: Option<i64>,
    pub fills: Vec<Fill>,
    pub orders: Vec<Order>,
    pub cancelled: Vec<u64>,
    pub signal: Option<Signal>,
    pub point: Equity,
}
