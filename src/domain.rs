//! All timestamps are exclusive bar ends or instants, in UTC seconds.
//! Prices are quoted per base unit. Quantities crossing the execution boundary are lots.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = serde_path_to_error::deserialize(&mut de).context("JSON 字段检查失败")?;
    de.end()?;
    Ok(value)
}

pub fn fingerprint(value: &impl Serialize) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}

pub fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn valid_name(value: &str) -> bool {
    (1..=80).contains(&value.trim().chars().count()) && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Instrument {
    pub exchange: String,
    pub symbol: String,
    pub tick_size: f64,
    pub lot_size: f64,
    pub contract_size: f64,
}

impl Instrument {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.exchange) && valid_id(&self.symbol),
            "交易所或合约代码无效"
        );
        for n in [
            self.tick_size,
            self.lot_size,
            self.contract_size,
            self.units(),
        ] {
            ensure!(
                (1e-12..=1e12).contains(&n),
                "价格步长、合约面值和数量步长必须有效"
            );
        }
        Ok(())
    }

    pub fn units(&self) -> f64 {
        self.lot_size * self.contract_size
    }

    pub fn round_price(&self, price: f64, buy: bool) -> f64 {
        let ticks = price / self.tick_size;
        let snap = if (ticks - ticks.round()).abs() < 1e-8 {
            ticks.round()
        } else if buy {
            ticks.ceil()
        } else {
            ticks.floor()
        };
        snap * self.tick_size
    }

    pub fn lots_for(&self, notional: f64, price: f64) -> i64 {
        ((notional / (price * self.units()) + 1e-10).floor() as i64).max(0)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bar {
    pub ts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_at: Option<i64>,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liquidity_lots: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_bps: Option<f64>,
}

impl Bar {
    pub fn visible(self) -> i64 {
        self.visible_at.unwrap_or(self.ts)
    }
    pub fn mark(self) -> f64 {
        self.mark.unwrap_or(self.close)
    }

    pub fn validate(self, interval: u32) -> Result<()> {
        ensure!(
            interval > 0
                && (i64::from(interval)..=253402300799).contains(&self.ts)
                && self.ts % i64::from(interval) == 0
                && self.visible() >= self.ts
                && self.visible() <= 253402300799,
            "无效时间或可见时点 {}",
            self.ts
        );
        ensure!(
            (1e-12..=1e12).contains(&self.low)
                && self.high <= 1e12
                && self.low <= self.open
                && self.open <= self.high
                && self.low <= self.close
                && self.close <= self.high
                && (0.0..=1e20).contains(&self.volume)
                && (1e-12..=1e12).contains(&self.mark())
                && self
                    .liquidity_lots
                    .is_none_or(|v| (0..=1_000_000_000_000).contains(&v))
                && self.funding_bps.is_none_or(|v| v.abs() <= 10000.0),
            "{} 存在无效 OHLC、成交量、标记价或资金费",
            self.ts
        );
        Ok(())
    }

    pub fn extend(&mut self, next: Self) {
        self.ts = next.ts;
        self.visible_at = next.visible_at;
        self.high = self.high.max(next.high);
        self.low = self.low.min(next.low);
        self.close = next.close;
        self.mark = next.mark;
        self.funding_bps = next.funding_bps;
        self.volume += next.volume;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Long,
    Short,
}

impl Side {
    pub const BOTH: [Self; 2] = [Self::Long, Self::Short];
    pub fn sign(self) -> f64 {
        match self {
            Self::Long => 1.,
            Self::Short => -1.,
        }
    }
    pub fn other(self) -> Self {
        match self {
            Self::Long => Self::Short,
            Self::Short => Self::Long,
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}
