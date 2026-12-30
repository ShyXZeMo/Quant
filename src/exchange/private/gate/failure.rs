//! Never forward a Gate message, an unrecognized label, a URL or a response
//! body. Gate can include the client's IP, user ID or request data in errors.
use super::{ACCOUNT, DETAIL, POSITIONS, UNIFIED};
use serde_json::Value;

pub(in crate::exchange::private) struct RequestInfo {
    network: &'static str,
    step: &'static str,
    permission: &'static str,
}

const SETTINGS: &str = "请核对 Gate 永续合约设置权限、账户限制及 IP 白名单。";
const IP: &str = "请求 IP 不在该密钥的白名单中。请核对运行 QuantXZeMo 的电脑或服务器的公网出口 IP，保留白名单限制。";

impl RequestInfo {
    pub(in crate::exchange::private) fn new(path: &str, demo: bool) -> Self {
        const FUTURES: &str = "请核对这组 API v4 密钥的永续合约读取权限、账户状态和 IP 白名单。";
        let (step, permission) = match path {
            ACCOUNT => ("USDT 永续账户", FUTURES),
            POSITIONS => ("USDT 永续持仓", FUTURES),
            "/api/v4/futures/usdt/set_position_mode" => ("切换持仓模式", SETTINGS),
            "/api/v4/futures/usdt/positions/cross_mode"
            | "/api/v4/futures/usdt/dual_comp/positions/cross_mode" => ("切换保证金模式", SETTINGS),
            p if (p.starts_with("/api/v4/futures/usdt/positions/")
                && p.ends_with("/set_leverage"))
                || (p.starts_with("/api/v4/futures/usdt/dual_comp/positions/")
                    && p.ends_with("/leverage")) =>
            {
                ("设置合约杠杆", SETTINGS)
            }
            p if p.starts_with("/api/v4/futures/usdt/positions/")
                || p.starts_with("/api/v4/futures/usdt/dual_comp/positions/") =>
            {
                ("读取合约设置", FUTURES)
            }
            "/api/v4/futures/usdt/orders" => ("普通委托", FUTURES),
            "/api/v4/futures/usdt/price_orders" => ("条件委托", FUTURES),
            UNIFIED => (
                "统一账户余额",
                "当前保证金模式还需读取统一账户。请核对该账户的统一账户读取权限。",
            ),
            DETAIL => (
                "账户身份",
                "合约数据没有提供账户标识。请核对该密钥读取账户详情的权限。",
            ),
            _ => (
                "合约操作",
                "请核对该密钥的操作权限、IP 白名单及交易所回执。",
            ),
        };
        Self {
            network: if demo { "模拟盘" } else { "主网" },
            step,
            permission,
        }
    }

    pub(in crate::exchange::private) fn error(&self, status: u16, reply: &Value) -> anyhow::Error {
        let label = reply["label"].as_str().unwrap_or("");
        let (code, hint) = detail(label, status, reply, self.permission);
        let separator = if code.is_empty() { "" } else { " · " };
        anyhow::anyhow!(
            "Gate {} · {}（HTTP {status}{separator}{code}）{hint}",
            self.network,
            self.step
        )
    }
}

// Keep a single allowlist for both the operator's screen and persisted
// diagnostics. Never include an unrecognized label or a raw error body.
fn detail<'a>(
    label: &'a str,
    status: u16,
    reply: &Value,
    permission: &'static str,
) -> (&'a str, &'static str) {
    match label {
        "IP_FORBIDDEN" => (label, IP),
        "FORBIDDEN" if whitelist_message(&reply["message"]) => (label, IP),
        "FORBIDDEN" => (label, permission),
        "READ_ONLY" if permission == SETTINGS => (
            label,
            "Gate 标记此密钥为只读，不能修改合约设置。请先核对账户与本次确认的设置。",
        ),
        "READ_ONLY" => (
            label,
            "Gate 标记此密钥为只读。核验仅读取账户，请核对该接口的访问范围，无需开启实盘下单。",
        ),
        "INVALID_KEY" | "INVALID_CREDENTIALS" => (
            label,
            "请核对这组 API v4 密钥是否有效，以及主网或模拟盘是否选对。",
        ),
        "INVALID_SIGNATURE" => (
            label,
            "签名校验失败。请确认已保存的 API Key 和 Secret 属于同一组，且复制完整。",
        ),
        "MISSING_REQUIRED_HEADER" => (label, "Gate 未收到完整的认证请求头，请检查网络代理配置。"),
        "REQUEST_EXPIRED" => (
            label,
            "请求时间戳已过期。请同步运行 QuantXZeMo 的设备系统时间后再核验。",
        ),
        "ACCOUNT_LOCKED" => (label, "账户被锁定，请在 Gate 核对账户状态。"),
        "ACCOUNT_NOT_FOUND" | "USER_NOT_FOUND" => {
            (label, "请核对对应环境的账户及 USDT 永续合约是否已开通。")
        }
        "INVALID_PARAM_VALUE" | "MISSING_REQUIRED_PARAM" | "INVALID_REQUEST_BODY" => (
            label,
            "请求参数未通过，请核对合约、持仓模式、保证金模式和杠杆。",
        ),
        "LEVERAGE_TOO_HIGH" | "LEVERAGE_TOO_LOW" => (
            label,
            "目标杠杆超出 Gate 当前允许范围，请核对合约和风险档位。",
        ),
        "RISK_LIMIT_EXCEEDED" | "RISK_LIMIT_TOO_HIGH" => {
            (label, "超出 Gate 风险限额，请核对当前合约风险档位。")
        }
        "POSITION_DUAL_MODE" => (
            label,
            "Gate 拒绝了当前双向模式下的操作，请核对持仓模式和合约设置。",
        ),
        "POSITION_CROSS_MARGIN" => (
            label,
            "Gate 拒绝了当前全仓模式下的操作，请核对合约保证金模式。",
        ),
        "ORDER_PENDING" | "POSITION_HOLDING" | "POSITION_IN_CLOSE" | "POSITION_IN_LIQUIDATION" => (
            label,
            "Gate 账户当前有持仓、挂单或未完成的平仓流程，请先核对。",
        ),
        "CONTRACT_NOT_FOUND" | "CONTRACT_IN_DELISTING" => {
            (label, "请核对 Gate USDT 永续合约名称和交易状态。")
        }
        "NO_CHANGE" => (label, "Gate 报告设置未变化，请重新读取合约两侧设置。"),
        "TOO_MANY_REQUESTS" => (label, "请求频率过高，请稍后再试。"),
        _ if status == 400 => (
            "",
            "Gate 拒绝了请求，未识别具体原因。请先核对该步骤的参数和交易所实际状态。",
        ),
        _ if status == 403 && !reply.is_object() => (
            "",
            "未收到 Gate 的 JSON 错误信息。请检查网络出口、代理及 Gate 服务可用范围，暂时无法判断密钥权限。",
        ),
        _ if status == 403 => ("", permission),
        _ if status == 429 => ("", "请求频率过高，请稍后再试。"),
        _ if status >= 500 => ("", "交易所服务暂时不可用，请稍后核对。"),
        _ if (200..300).contains(&status) => {
            ("", "交易所未返回有效的成功响应，请核对网络和账户状态。")
        }
        _ => ("", "请求未通过，请核对账户环境及接口访问权限。"),
    }
}

#[derive(serde::Serialize)]
pub(crate) struct GateRejection {
    pub(crate) operation: &'static str,
    http_status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

pub(crate) fn gate_rejection(message: &str) -> Option<GateRejection> {
    // The task stores localized error text. Parse just our delimited header,
    // rechecking every field even for messages imported from a backup.
    let (_, body) = message
        .split_once("Gate 主网 · ")
        .or_else(|| message.split_once("Gate 模拟盘 · "))?;
    let (step, rest) = body.split_once("（HTTP ")?;
    let operation = match step {
        "设置合约杠杆" => "leverage",
        "切换保证金模式" => "margin",
        "切换持仓模式" => "position_mode",
        "读取合约设置" => "readback",
        "合约操作" if message.contains("交易所设置未核对通过") => "contract",
        _ => return None,
    };
    let (header, _) = rest.split_once('）')?;
    let (raw, label) = header.split_once(" · ").unwrap_or((header, ""));
    if raw.len() != 3 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let status: u16 = raw.parse().ok()?;
    if !(100..600).contains(&status) {
        return None;
    }
    let (known, _) = detail(label, status, &Value::Null, SETTINGS);
    Some(GateRejection {
        operation,
        http_status: status,
        label: (!known.is_empty()).then(|| known.to_owned()),
    })
}

fn whitelist_message(message: &Value) -> bool {
    const PREFIX: &str = "request ip not in whitelist";
    let Some(text) = message.as_str().map(str::trim_start) else {
        return false;
    };
    text.get(..PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(PREFIX))
        && text
            .as_bytes()
            .get(PREFIX.len())
            .is_none_or(|ch| ch.is_ascii_whitespace() || b":,.(".contains(ch))
}

#[cfg(test)]
mod tests {
    use super::RequestInfo;
    use serde_json::json;
    #[test]
    fn settings_errors_disclose_the_operation_but_never_echo_gate_payloads() {
        for (path, step, code) in [
            (
                "dual_comp/positions/ETH_USDT/leverage",
                "设置合约杠杆",
                "NO_CHANGE",
            ),
            (
                "positions/ETH_USDT/set_leverage",
                "设置合约杠杆",
                "LEVERAGE_TOO_HIGH",
            ),
            (
                "dual_comp/positions/cross_mode",
                "切换保证金模式",
                "POSITION_HOLDING",
            ),
            ("positions/cross_mode", "切换保证金模式", "ORDER_PENDING"),
            (
                "dual_comp/positions/ETH_USDT",
                "读取合约设置",
                "INVALID_PARAM_VALUE",
            ),
            ("set_position_mode", "切换持仓模式", "POSITION_DUAL_MODE"),
        ] {
            let request = RequestInfo::new(&format!("/api/v4/futures/usdt/{path}"), false);
            let detail = request
                .error(400, &json!({"label":code, "message":"private-value"}))
                .to_string();
            assert!(detail.contains(step) && detail.contains(code));
            assert!(!detail.contains("private-value") && !detail.contains(path));
            let unknown = request
                .error(400, &json!({"label":"SECRET_ID","message":"secret"}))
                .to_string();
            assert!(unknown.contains(step) && unknown.contains("未识别"));
            assert!(!unknown.contains("SECRET_ID") && !unknown.contains("secret"));
        }
    }
}
