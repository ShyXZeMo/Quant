//! Contract margin and one-way/hedge mode are independent settings.
//! Legacy profiles only expressed a Bitget preference. Preserve their
//! previous behavior on other venues until the owner chooses a common mode.
use super::{Client, Venue};
use anyhow::{Result, bail, ensure};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MarginMode {
    #[default]
    Isolated,
    Crossed,
}

impl MarginMode {
    pub(crate) fn from_profile(profile: &Value) -> Result<Self> {
        let common = profile.get("margin_mode");
        let old = profile.get("bitget_margin_mode");
        ensure!(
            common.is_none() || old.is_none(),
            "保证金模式重复，请只保留通用设置"
        );
        match common.or(old) {
            None => Ok(Self::Isolated),
            Some(v) if v == "isolated" => Ok(Self::Isolated),
            Some(v) if v == "crossed" => Ok(Self::Crossed),
            _ => bail!("保证金模式只能选择逐仓或全仓"),
        }
    }
    /// Legacy Gate profiles leave the contract margin unchanged. They
    /// cannot share an account unless the profile pins isolated margin.
    pub(crate) fn execution(venue: Venue, profile: &Value) -> Result<Option<Self>> {
        let mode = Self::from_profile(profile)?;
        Ok(
            if profile.get("margin_mode").is_some() || venue == Venue::Bitget {
                Some(mode)
            } else if venue == Venue::Gate {
                None
            } else {
                Some(Self::Isolated)
            },
        )
    }
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::Crossed => "crossed",
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Isolated => "逐仓",
            Self::Crossed => "全仓",
        }
    }
    pub(super) fn trade_code(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::Crossed => "cross",
        }
    }
    pub(super) fn parse(v: &Value) -> Result<Self> {
        match v.as_str() {
            Some("isolated" | "ISOLATED") => Ok(Self::Isolated),
            Some("cross" | "crossed" | "CROSS" | "CROSSED") => Ok(Self::Crossed),
            _ => bail!("交易所返回了无法核验的保证金模式"),
        }
    }
}

impl Client {
    pub(crate) fn use_margin(&mut self, profile: &Value) -> Result<()> {
        let mode = MarginMode::execution(self.venue, profile)?;
        self.keep_gate_margin = mode.is_none();
        self.margin = mode.unwrap_or_default();
        Ok(())
    }
}
