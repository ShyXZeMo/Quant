//! Gate returns the same UID on several signed read endpoints. Request extra
//! permissions only as a last resort when no futures record identifies the user.
mod failure;
pub(super) use failure::RequestInfo;
pub(crate) use failure::{GateRejection, gate_rejection};

use super::{
    Snapshot, Venue, amount,
    snapshot::{holdings, identity},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

const ACCOUNT: &str = "/api/v4/futures/usdt/accounts";
const POSITIONS: &str = "/api/v4/futures/usdt/positions";
const UNIFIED: &str = "/api/v4/unified/accounts";
const DETAIL: &str = "/api/v4/account/detail";

#[derive(Default)]
struct User(Option<u64>);

impl User {
    fn observe(&mut self, row: &Value) -> Result<()> {
        for value in [&row["user"], &row["user_id"]] {
            if value.is_null() {
                continue;
            }
            let id = value
                .as_u64()
                .or_else(|| {
                    let raw = value.as_str()?;
                    (raw.len() <= 20 && raw.bytes().all(|b| b.is_ascii_digit()))
                        .then(|| raw.parse().ok())?
                })
                .filter(|&n| n != 0)
                .context("Gate 返回的账户标识无效，核验已停止")?;
            ensure!(
                self.0.is_none_or(|n| n == id),
                "Gate 各接口账户身份不一致，核验已停止"
            );
            self.0 = Some(id);
        }
        Ok(())
    }
}

pub(super) fn position_mode(account: &Value) -> &'static str {
    let legacy = &account["in_dual_mode"];
    match &account["position_mode"] {
        v if v == "single" && (legacy.is_null() || legacy == false) => "single",
        v if v == "dual" && (legacy.is_null() || legacy == true) => "dual",
        Value::Null if legacy == false => "single",
        Value::Null if legacy == true => "dual",
        _ => "view", // Includes dual_plus, unsupported and contradictory modes.
    }
}

pub(super) async fn read<F: Future<Output = Result<Value>> + Send>(
    mut get: impl FnMut(&'static str, &'static str) -> F,
    checked_at: i64,
    observed: &std::sync::OnceLock<u64>,
) -> Result<(String, Snapshot)> {
    let account = get(ACCOUNT, "").await?;
    ensure!(account["currency"] == "USDT", "Gate 未返回 USDT 结算账户");
    let mut user = User::default();
    user.observe(&account)?;
    let unrealized = amount(&account["unrealised_pnl"])?;
    let mut available = amount(&account["available"])?;

    let list = get(POSITIONS, "holding=true&limit=100").await?;
    let rows = list
        .as_array()
        .context("Gate 持仓列表不可用，未认定为空仓")?;
    ensure!(rows.len() < 100, "Gate 持仓分页未核对完整");
    for row in rows {
        user.observe(row)?;
    }

    let (equity, mode) = match &account["margin_mode"] {
        v if v == 0 || v == "0" => {
            let total = amount(&account["total"])? + unrealized;
            ensure!(total.is_finite(), "Gate 权益数值异常");
            (Some(total), position_mode(&account))
        }
        v if matches!(v.as_u64(), Some(1..=3)) || matches!(v.as_str(), Some("1" | "2" | "3")) => {
            let unified = get(UNIFIED, "").await?;
            user.observe(&unified)?;
            let usdt = &unified["balances"]["USDT"];
            available = if unified["locked"] == true {
                0.
            } else {
                available.min(amount(&usdt["available"])?)
            };
            (Some(amount(&usdt["equity"])?), "view")
        }
        // Legacy replies may omit margin_mode. Do not guess a balance or
        // silently promote these to an executable classic account.
        Value::Null => (None, "view"),
        _ => anyhow::bail!("Gate 保证金模式无法识别，无法核对权益"),
    };

    if user.0.is_none() && rows.is_empty() {
        // A flat account may have a zero-size position record carrying its UID.
        // This lookup must never substitute for the required holdings above.
        let records = get(POSITIONS, "holding=false&limit=1").await?;
        let sample = records
            .as_array()
            .context("Gate 未返回可供核对身份的持仓记录")?;
        ensure!(sample.len() <= 1, "Gate 账户身份查询分页异常");
        if let Some(record) = sample.first() {
            ensure!(
                amount(&record["size"])? == 0.,
                "Gate 持仓已变化，请重新核验"
            );
            user.observe(record)?;
        }
    }
    if user.0.is_none() {
        user.observe(&get(DETAIL, "").await?)?;
    }
    let uid = user.0.context("Gate 未返回有效账户标识，无法核验身份")?;
    ensure!(
        *observed.get_or_init(|| uid) == uid,
        "Gate 交易所账户身份已变化"
    );
    Ok((
        identity(Venue::Gate, &Value::from(uid))?,
        Snapshot {
            checked_at,
            equity,
            available,
            unrealized,
            mode: mode.into(),
            positions: holdings(Venue::Gate, &list, mode)?,
        },
    ))
}

#[cfg(test)]
mod tests;
