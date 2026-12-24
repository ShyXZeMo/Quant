//! Never forward a Gate message, an unrecognized label, a URL or a response
//! body. Gate can include the client's IP, user ID or request data in errors.
use super::{ACCOUNT, DETAIL, POSITIONS, UNIFIED};
use serde_json::Value;

pub(in crate::exchange::private) struct RequestInfo {
    network: &'static str,
    step: &'static str,
    permission: &'static str,
}

const IP: &str = "请求 IP 不在该密钥的白名单中。请核对运行 QuantXZeMo 的电脑或服务器的公网出口 IP，保留白名单限制。";

impl RequestInfo {
    pub(in crate::exchange::private) fn new(path: &str, demo: bool) -> Self {
        const FUTURES: &str = "请核对这组 API v4 密钥的永续合约读取权限、账户状态和 IP 白名单。";
        let (step, permission) = match path {
            ACCOUNT => ("USDT 永续账户", FUTURES),
            POSITIONS => ("USDT 永续持仓", FUTURES),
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
        let (code, hint) = match label {
            "IP_FORBIDDEN" => (label, IP),
            "FORBIDDEN" if whitelist_message(&reply["message"]) => (label, IP),
            "FORBIDDEN" => (label, self.permission),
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
            "MISSING_REQUIRED_HEADER" => {
                (label, "Gate 未收到完整的认证请求头，请检查网络代理配置。")
            }
            "REQUEST_EXPIRED" => (
                label,
                "请求时间戳已过期。请同步运行 QuantXZeMo 的设备系统时间后再核验。",
            ),
            "ACCOUNT_LOCKED" => (label, "账户被锁定，请在 Gate 核对账户状态。"),
            "ACCOUNT_NOT_FOUND" | "USER_NOT_FOUND" => {
                (label, "请核对对应环境的账户及 USDT 永续合约是否已开通。")
            }
            "TOO_MANY_REQUESTS" => (label, "请求频率过高，请稍后再试。"),
            _ if status == 403 && !reply.is_object() => (
                "",
                "未收到 Gate 的 JSON 错误信息。请检查网络出口、代理及 Gate 服务可用范围，暂时无法判断密钥权限。",
            ),
            _ if status == 403 => ("", self.permission),
            _ if status == 429 => ("", "请求频率过高，请稍后再试。"),
            _ if status >= 500 => ("", "交易所服务暂时不可用，请稍后核对。"),
            _ if (200..300).contains(&status) => {
                ("", "交易所未返回有效的成功响应，请核对网络和账户状态。")
            }
            _ => ("", "请求未通过，请核对账户环境及接口访问权限。"),
        };
        let separator = if code.is_empty() { "" } else { " · " };
        anyhow::anyhow!(
            "Gate {} · {}（HTTP {status}{separator}{code}）{hint}",
            self.network,
            self.step
        )
    }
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
