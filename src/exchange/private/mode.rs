//! A strategy fixes the required mode. Changing the venue requires separate,
//! one-use owner consent for an exact transition at task startup.
use super::{Client, Venue};
use crate::{domain::Side, workbench::consent::ModePermit};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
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
    pub fn from_snapshot(actual: &str) -> Result<Self> {
        match actual {
            "single" => Ok(Self::Single),
            "dual" => Ok(Self::Dual),
            _ => anyhow::bail!("当前账户持仓模式未知或不受支持，无法切换"),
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
            "策略要求{name}持仓，请使用匹配的账户或在网页启动时确认切换。"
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

impl PositionMode {
    pub(super) fn change_request(self, venue: Venue) -> (&'static str, &'static str, Value) {
        let dual = self == Self::Dual;
        match venue {
            Venue::Gate => (
                "/api/v4/futures/usdt/set_position_mode",
                if dual {
                    "position_mode=dual"
                } else {
                    "position_mode=single"
                },
                Value::Null,
            ),
            Venue::Bitget => (
                "/api/v3/account/set-hold-mode",
                "",
                json!({"holdMode": if dual { "hedge_mode" } else { "one_way_mode" }}),
            ),
            Venue::Okx => (
                "/api/v5/account/set-position-mode",
                "",
                json!({"posMode": if dual { "long_short_mode" } else { "net_mode" }}),
            ),
            Venue::Binance => (
                "/fapi/v1/positionSide/dual",
                "",
                json!({"dualSidePosition": if dual { "true" } else { "false" }}),
            ),
        }
    }

    // The outer Bitget/OKX status has already been checked by wire::decode.
    // Even a positive reply requires an independent signed account read.
    pub(super) fn check_reply(self, venue: Venue, data: &Value) -> Result<()> {
        let ok = match venue {
            Venue::Gate => {
                data["currency"] == "USDT" && super::gate::position_mode(data) == self.name()
            }
            Venue::Bitget => data == "success",
            Venue::Okx => data.as_array().is_some_and(|rows| {
                rows.len() == 1
                    && rows[0]["posMode"]
                        == if self == Self::Dual {
                            "long_short_mode"
                        } else {
                            "net_mode"
                        }
            }),
            Venue::Binance => data["code"] == 200 && data["msg"] == "success",
        };
        ensure!(ok, "交易所未返回预期的持仓模式切换回执");
        Ok(())
    }
}

impl Client {
    pub(crate) async fn switch_position_mode(&self, permit: ModePermit) -> Result<()> {
        ensure!(self.can_dispatch(), "当前任务未获交易所执行授权");
        let to = permit.target();
        let (path, query, body) = to.change_request(self.venue);
        let reply = self.call(path, query, Some(&body)).await?;
        to.check_reply(self.venue, &reply)
    }
}
