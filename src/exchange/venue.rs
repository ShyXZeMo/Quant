//! Shared USDT perpetual identifiers. One canonical symbol is used in
//! profiles, tape metadata, account assignments and execution journals.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// Additional public markets on a request. Sorting and deduplication also
/// make the request key and the order of floating point sums deterministic.
pub type MarketGroup = std::collections::BTreeSet<Venue>;

#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Serialize,
    Deserialize,
    Default,
    Hash,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Venue {
    #[default]
    Gate,
    Bitget,
    Okx,
    Binance,
}

impl FromStr for Venue {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "gate" => Ok(Self::Gate),
            "bitget" => Ok(Self::Bitget),
            "okx" => Ok(Self::Okx),
            "binance" => Ok(Self::Binance),
            _ => bail!("请选择 Gate、Bitget、OKX 或 Binance"),
        }
    }
}

impl Venue {
    pub fn id(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::Bitget => "bitget",
            Self::Okx => "okx",
            Self::Binance => "binance",
        }
    }
    pub fn contract(self, symbol: &str) -> Result<String> {
        ensure!(symbol_ok(symbol), "合约须使用 ETH_USDT 格式");
        let base = &symbol[..symbol.len() - 5];
        Ok(match self {
            Self::Gate => symbol.to_owned(),
            Self::Bitget | Self::Binance => format!("{base}USDT"),
            Self::Okx => format!("{base}-USDT-SWAP"),
        })
    }
    pub fn needs_passphrase(self) -> bool {
        matches!(self, Self::Bitget | Self::Okx)
    }
}

pub fn symbol_ok(s: &str) -> bool {
    s.len() <= 40
        && s.strip_suffix("_USDT").is_some_and(|b| {
            !b.is_empty()
                && b.bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}
