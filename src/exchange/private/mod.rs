//! Narrow adapters for private USDT perpetual accounts. Every request uses
//! fixed venue hosts. API keys never travel on a public-market request.
mod bitget;
mod margin;
mod settings;
pub(crate) use margin::MarginMode;
pub(crate) use settings::Adjustment;
mod funding;
mod gate;
pub(crate) use funding::Billing;
pub(crate) use gate::{GateRejection, gate_rejection};
mod guards;
pub(crate) use guards::{Guard, Guards};
mod mode;
mod orders;
pub(crate) use mode::PositionMode;
mod preflight;
mod receipts;
#[cfg(test)]
mod tests;
mod wire;
pub(crate) use orders::Request;
pub(crate) use wire::{ReadUnavailable, confirm_read};
mod snapshot;
pub use snapshot::Snapshot;

use super::{credentials::Credentials, venue::Venue};
use anyhow::{Result, ensure};
use serde_json::Value;

#[cfg(test)]
type ExchangeFixture = Box<dyn Fn(&reqwest::Request) -> Result<Value> + Send + Sync>;

pub struct Client {
    #[cfg(test)]
    pub(crate) fixture: Option<ExchangeFixture>,
    http: reqwest::Client,
    venue: Venue,
    keys: Credentials,
    gate_user: std::sync::OnceLock<u64>,
    demo: bool,
    pub(crate) margin: MarginMode,
    keep_gate_margin: bool,
    live_permit: Option<crate::workbench::consent::Permit>,
}
impl Client {
    pub(crate) fn authorize(&mut self, permit: crate::workbench::consent::Permit) {
        self.live_permit = Some(permit);
    }
    fn can_dispatch(&self) -> bool {
        self.demo || (self.live_permit.is_some() && crate::workbench::consent::allowed())
    }
    pub fn new(venue: Venue, environment: &str, keys: Credentials) -> Result<Self> {
        ensure!(matches!(environment, "demo" | "live"), "请选择交易所环境");
        keys.validate(venue)?;
        Ok(Self {
            #[cfg(test)]
            fixture: None,
            http: crate::market::collector::client()?,
            venue,
            keys,
            gate_user: Default::default(),
            demo: environment == "demo",
            margin: MarginMode::default(),
            keep_gate_margin: false,
            live_permit: None,
        })
    }
}
fn amount(v: &Value) -> Result<f64> {
    let raw = v.as_str().unwrap_or("");
    let value = v
        .as_f64()
        .or_else(|| raw.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .ok_or_else(|| anyhow::anyhow!("交易所金额字段缺失或无效"))?;
    ensure!(
        value != 0.
            || !raw
                .split(['e', 'E'])
                .next()
                .unwrap_or("")
                .bytes()
                .any(|b| matches!(b, b'1'..=b'9')),
        "金额低于可表示范围"
    );
    Ok(value)
}
fn single<'a>(list: &'a Value, label: &str, filter: impl Fn(&Value) -> bool) -> Result<&'a Value> {
    ensure!(
        list.is_array(),
        "未收到{label}列表，请检查账户类型与读取权限"
    );
    let mut matches = list.as_array().into_iter().flatten().filter(|v| filter(v));
    let row = matches
        .next()
        .ok_or_else(|| anyhow::anyhow!("交易所未返回{label}"))?;
    ensure!(
        matches.next().is_none(),
        "交易所返回多条{label}，无法确认唯一记录"
    );
    Ok(row)
}
