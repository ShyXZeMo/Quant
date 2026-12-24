//! The compiled strategy fixes the execution mode. An account snapshot
//! can confirm it, never override it or trigger a mode change.
use crate::domain::Side;
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PositionMode {
    Single,
    Dual,
}
impl PositionMode {
    pub fn required(hedge: bool) -> Self {
        if hedge { Self::Dual } else { Self::Single }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Dual => "dual",
        }
    }
    pub fn check(self, actual: &str) -> Result<()> {
        let name = if self == Self::Dual {
            "双向"
        } else {
            "单向"
        };
        ensure!(
            actual == self.name(),
            "策略要求{name}持仓，请选用已核验、持仓模式匹配的账户。账户设置未更改。"
        );
        Ok(())
    }
    pub(super) fn pos_side(self, side: Side) -> &'static str {
        match (self, side) {
            (Self::Single, _) => "net",
            (_, Side::Long) => "long",
            (_, Side::Short) => "short",
        }
    }
    pub(super) fn binance_side(self, side: Side) -> &'static str {
        match (self, side) {
            (Self::Single, _) => "BOTH",
            (_, Side::Long) => "LONG",
            (_, Side::Short) => "SHORT",
        }
    }
}
