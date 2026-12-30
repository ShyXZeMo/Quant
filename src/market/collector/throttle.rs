//! Respect public REST rate limits across concurrent charts and downloads.
//! The registry contains only application-defined public hosts.
use reqwest::{StatusCode, header::RETRY_AFTER};
use std::{
    collections::HashMap,
    fmt,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone)]
pub(crate) struct Throttled {
    host: String,
    status: u16,
    until: Instant,
}

impl Throttled {
    pub(crate) fn remaining(&self) -> u64 {
        (self
            .until
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            .ceil() as u64)
            .max(1)
    }
}
impl fmt::Display for Throttled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.remaining();
        write!(
            f,
            "{} 公开行情暂时限流（HTTP {}），约 {} 秒后重试",
            self.host, self.status, seconds
        )
    }
}
impl std::error::Error for Throttled {}

static PAUSES: LazyLock<Mutex<HashMap<String, Throttled>>> = LazyLock::new(Default::default);

pub(super) fn check(host: &str) -> Result<(), Throttled> {
    let mut pauses = PAUSES.lock().unwrap();
    if let Some(limit) = pauses.get(host) {
        if limit.until > Instant::now() {
            return Err(limit.clone());
        }
        pauses.remove(host);
    }
    Ok(())
}

fn retry_seconds(value: &str, now: SystemTime) -> Option<u64> {
    if let Ok(seconds) = value.trim().parse() {
        return Some(seconds);
    }
    let timestamp = chrono::DateTime::parse_from_rfc2822(value.trim())
        .ok()?
        .timestamp();
    let delta = timestamp.checked_sub(now.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)?;
    delta.try_into().ok()
}

fn pause(host: &str, status: StatusCode, retry: Option<u64>) -> Result<(), Throttled> {
    let fallback = match status {
        StatusCode::IM_A_TEAPOT => 120,
        StatusCode::TOO_MANY_REQUESTS => 60,
        _ => return Ok(()),
    };
    let delay = Duration::from_secs(retry.unwrap_or(fallback).max(1));
    let now = Instant::now();
    let until = now
        .checked_add(delay)
        .unwrap_or(now + Duration::from_secs(fallback));
    let mut pauses = PAUSES.lock().unwrap();
    let limit = pauses.entry(host.to_owned()).or_insert_with(|| Throttled {
        host: host.to_owned(),
        status: status.as_u16(),
        until,
    });
    // A later response from an already in-flight request cannot shorten a ban.
    if limit.until < until {
        limit.until = until;
        limit.status = status.as_u16();
    }
    Err(limit.clone())
}

// USD-M can include its deadline in the -1003 response body even without
// Retry-After. Extract only the bounded numeric time. The message contains
// the caller's IP and must never be copied into an error or a ledger.
fn binance_seconds(bytes: &[u8], now_ms: u64) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if v["code"].as_i64() != Some(-1003) {
        return None;
    }
    let tail = v["msg"].as_str()?.split_once("banned until ")?.1;
    let end = tail.split(|c: char| !c.is_ascii_digit()).next()?;
    if end.len() != 13 {
        return None;
    }
    let wait = end.parse::<u64>().ok()?.checked_sub(now_ms)?;
    Some(wait.div_ceil(1000))
}
pub(super) async fn observe_rest(
    host: &str,
    response: &mut reqwest::Response,
) -> Result<(), Throttled> {
    if host != "fapi.binance.com" || response.status() != StatusCode::IM_A_TEAPOT {
        return observe(host, response);
    }
    let now = SystemTime::now();
    let retry = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| retry_seconds(s, now));
    let mut raw = vec![];
    while let Ok(Some(bytes)) = response.chunk().await {
        if raw.len() + bytes.len() > 4096 {
            raw.clear();
            break;
        }
        raw.extend_from_slice(&bytes);
    }
    let ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    pause(
        host,
        response.status(),
        retry.max(binance_seconds(&raw, ms)),
    )
}
pub(super) fn observe(host: &str, response: &reqwest::Response) -> Result<(), Throttled> {
    let retry = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| retry_seconds(v, SystemTime::now()));
    pause(host, response.status(), retry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn funding_reads_respect_server_ban_deadline_and_reject_unrelated_text() {
        let msg=br#"{"code":-1003,"msg":"IP(redacted) banned until 1798606311556. Please use the websocket."}"#;
        assert_eq!(binance_seconds(msg, 1798606310000), Some(2));
        assert_eq!(binance_seconds(msg, 1798606312000), None);
        assert_eq!(
            binance_seconds(br#"{"code":-1003,"msg":"banned until 9"}"#, 0),
            None
        );
        assert_eq!(
            binance_seconds(br#"{"code":-1,"msg":"banned until 1798606311556."}"#, 0),
            None
        );
        assert_eq!(binance_seconds(b"unrelated", 0), None);
    }

    #[test]
    fn respects_retry_after_in_both_http_formats() {
        assert_eq!(retry_seconds(" 42 ", UNIX_EPOCH), Some(42));
        assert_eq!(
            retry_seconds("Thu, 01 Jan 1970 00:01:30 GMT", UNIX_EPOCH),
            Some(90)
        );
        assert_eq!(retry_seconds("invalid", UNIX_EPOCH), None);
    }

    #[test]
    fn pauses_are_per_public_host_and_never_weakened_by_concurrent_requests() {
        let host = "test-rate.invalid";
        pause(host, StatusCode::NOT_FOUND, None).unwrap();
        check(host).unwrap();
        let first = pause(host, StatusCode::IM_A_TEAPOT, None).unwrap_err();
        let next = pause(host, StatusCode::TOO_MANY_REQUESTS, Some(1)).unwrap_err();
        assert_eq!(first.until, next.until);
        assert_eq!(check(host).unwrap_err().status, 418);
        check("other.invalid").unwrap();
        PAUSES.lock().unwrap().get_mut(host).unwrap().until = Instant::now();
        check(host).unwrap();
    }
}
