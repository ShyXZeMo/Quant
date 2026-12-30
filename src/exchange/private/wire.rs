//! Only the adapters below choose a path, host, method and signing convention.
//! Never bubble raw responses, URLs containing signatures, or HTTP request
//! objects into workspace messages.
use super::{Client, gate::RequestInfo};
use crate::exchange::venue::Venue;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::{Request, header::HeaderValue};
use ring::hmac;
use serde_json::Value;
use sha2::{Digest, Sha512};
use zeroize::Zeroizing;

/// A failed signed GET is retryable. Never propagate a URL, response body
/// or raw reqwest error from a private endpoint.
#[derive(Debug)]
pub(crate) struct ReadUnavailable(pub(crate) u64);
impl std::fmt::Display for ReadUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("账户只读查询暂时不可用")
    }
}
impl std::error::Error for ReadUnavailable {}

/// For brief interruptions in signed GET checks before or after a write.
/// Never retry the write or any permanent rejection. An unresolved order
/// is handed to reconciliation, never marked cancelled or filled.
pub(crate) async fn confirm_read<T, F: Future<Output = Result<T>>>(
    stage: &'static str,
    mut read: impl FnMut() -> F,
) -> Result<T> {
    for (attempt, delay) in [180, 400, 800].into_iter().enumerate() {
        match read().await {
            Err(e)
                if e.downcast_ref::<ReadUnavailable>()
                    .is_some_and(|r| r.0 == 0) =>
            {
                eprintln!(
                    "exchange_confirmation stage={stage} attempt={} retry_ms={delay}",
                    attempt + 1
                );
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            other => return other,
        }
    }
    read().await
}

pub(super) fn auth(raw: &str) -> Result<HeaderValue> {
    let mut h = HeaderValue::from_str(raw).context("账户授权字段不合法")?;
    h.set_sensitive(true);
    Ok(h)
}
fn join(path: &str, query: &str) -> String {
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}
#[derive(Debug)]
struct InterruptedBody;
impl std::fmt::Display for InterruptedBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("交易所响应不完整")
    }
}
impl std::error::Error for InterruptedBody {}
pub(super) async fn read_body(
    mut res: reqwest::Response,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(part) = res.chunk().await.map_err(|_| InterruptedBody)? {
        ensure!(part.len() <= limit - bytes.len(), "交易所响应超出限制");
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

impl Client {
    pub(super) fn host(&self) -> &'static str {
        match (self.venue, self.demo) {
            (Venue::Gate, false) => "https://api.gateio.ws",
            (Venue::Gate, true) => "https://api-testnet.gateapi.io",
            (Venue::Bitget, _) => "https://api.bitget.com",
            (Venue::Okx, _) => "https://openapi.okx.com",
            (Venue::Binance, false) => "https://fapi.binance.com",
            (Venue::Binance, true) => "https://demo-fapi.binance.com",
        }
    }

    pub(super) fn signed(
        &self,
        path: &str,
        query: &str,
        payload: Option<&Value>,
        ms: i64,
        delete: bool,
    ) -> Result<Request> {
        ensure!(
            path.starts_with('/')
                && !path.contains("..")
                && !path.contains('?')
                && !query.contains('#'),
            "无效的交易所接口"
        );
        let post = payload.is_some();
        let method = if delete {
            "DELETE"
        } else if post {
            "POST"
        } else {
            "GET"
        };
        let host = self.host();
        let k = &self.keys;
        // Gate's position-mode POST signs an empty body; its parameter is in the query.
        let mut body = payload
            .filter(|data| !(self.venue == Venue::Gate && data.is_null()))
            .map(serde_json::to_string)
            .transpose()?
            .unwrap_or_default();
        let sign = |alg, bytes: &[u8]| hmac::sign(&hmac::Key::new(alg, k.secret.as_bytes()), bytes);
        let start = |target: &str| {
            if delete {
                self.http.delete(target)
            } else if post {
                self.http.post(target)
            } else {
                self.http.get(target)
            }
        };
        let target = join(path, query);
        let mut req = match self.venue {
            Venue::Gate => {
                let time = (ms / 1000).to_string();
                let hash = hex::encode(Sha512::digest(body.as_bytes()));
                let message = format!("{method}\n{path}\n{query}\n{hash}\n{time}");
                let sig = hex::encode(sign(hmac::HMAC_SHA512, message.as_bytes()));
                start(&format!("{host}{target}"))
                    .header("Accept", "application/json")
                    .header("KEY", auth(&k.key)?)
                    .header("Timestamp", time)
                    .header("SIGN", auth(&sig)?)
                    .header("X-Gate-Size-Decimal", "1")
            }
            Venue::Bitget | Venue::Okx => {
                let okx = self.venue == Venue::Okx;
                let time = if okx {
                    DateTime::<Utc>::from_timestamp_millis(ms)
                        .context("时间无效")?
                        .to_rfc3339_opts(SecondsFormat::Millis, true)
                } else {
                    ms.to_string()
                };
                let prefix = if okx { "OK-ACCESS" } else { "ACCESS" };
                let message = format!("{time}{method}{target}{body}");
                let sig = STANDARD.encode(sign(hmac::HMAC_SHA256, message.as_bytes()));
                let mut req = start(&format!("{host}{target}"))
                    .header(format!("{prefix}-KEY"), auth(&k.key)?)
                    .header(format!("{prefix}-PASSPHRASE"), auth(&k.passphrase)?)
                    .header(format!("{prefix}-TIMESTAMP"), time)
                    .header(format!("{prefix}-SIGN"), auth(&sig)?);
                if self.demo {
                    req = req.header(
                        if okx {
                            "x-simulated-trading"
                        } else {
                            "paptrading"
                        },
                        "1",
                    );
                }
                req
            }
            Venue::Binance => {
                let mut params = query.to_owned();
                if let Some(row) = payload {
                    ensure!(params.is_empty(), "合约参数重复");
                    for (name, value) in row.as_object().context("委托格式无效")? {
                        let val = value.as_str().context("委托参数须是文本")?;
                        ensure!(
                            val.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                            "委托参数包含非法字符"
                        );
                        if !params.is_empty() {
                            params.push('&');
                        }
                        params.push_str(&format!("{name}={val}"));
                    }
                }
                if !params.is_empty() {
                    params.push('&');
                }
                params.push_str(&format!("recvWindow=5000&timestamp={ms}"));
                let sig = hex::encode(sign(hmac::HMAC_SHA256, params.as_bytes()));
                let signed = format!("{params}&signature={sig}");
                let url = if post {
                    body = signed;
                    format!("{host}{path}")
                } else {
                    format!("{host}{path}?{signed}")
                };
                start(&url).header("X-MBX-APIKEY", auth(&k.key)?)
            }
        };
        if self.venue == Venue::Gate && method == "GET" {
            req = req.header("Content-Type", "application/json");
        }
        if post {
            req = req
                .header(
                    "Content-Type",
                    if self.venue == Venue::Binance {
                        "application/x-www-form-urlencoded"
                    } else {
                        "application/json"
                    },
                )
                .body(body);
        }
        req.build()
            .map_err(|_| anyhow::anyhow!("交易所请求无法构造"))
    }
    pub(super) async fn call(
        &self,
        path: &str,
        query: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let req = self.signed(path, query, body, Utc::now().timestamp_millis(), false)?;
        self.send(req).await
    }
    pub(super) async fn delete(&self, path: &str, query: &str) -> Result<Value> {
        let req = self.signed(path, query, None, Utc::now().timestamp_millis(), true)?;
        self.send(req).await
    }
    async fn send(&self, req: Request) -> Result<Value> {
        let gate =
            (self.venue == Venue::Gate).then(|| RequestInfo::new(req.url().path(), self.demo));
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            let body = fixture(&req)?.to_string();
            return self
                .decode(gate, axum::http::Response::new(body).into())
                .await;
        }
        let res = self
            .http
            .execute(req)
            .await
            .map_err(|_| anyhow::anyhow!("交易所连接未确认，请核对网络、系统时间和回执"))?;
        self.decode(gate, res).await
    }

    pub(super) async fn decode(
        &self,
        gate: Option<RequestInfo>,
        res: reqwest::Response,
    ) -> Result<Value> {
        let status = res.status();
        if !status.is_success() {
            if let Some(info) = gate {
                let reply = read_body(res, 16 * 1024)
                    .await
                    .ok()
                    .and_then(|body| serde_json::from_slice(&body).ok())
                    .unwrap_or(Value::Null);
                return Err(info.error(status.as_u16(), &reply));
            }
            bail!(
                "交易所请求未通过（HTTP {}），请检查账户环境、权限及时间",
                status.as_u16()
            );
        }
        let bytes = read_body(res, 2 * 1024 * 1024).await?;
        let mut result: Value = serde_json::from_slice(&bytes).map_err(|_| match &gate {
            Some(info) => info.error(status.as_u16(), &Value::Null),
            None => anyhow::anyhow!("交易所响应格式无效"),
        })?;
        if let Some(info) = gate {
            if result.get("label").is_some() {
                return Err(info.error(status.as_u16(), &result));
            }
            return Ok(result);
        }
        let expected = match self.venue {
            Venue::Bitget => "00000",
            Venue::Okx => "0",
            _ => return Ok(result),
        };
        if result["code"] != expected {
            let code = result["code"]
                .as_str()
                .filter(|s| s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or("未知");
            bail!("交易所未确认请求，代码 {code}");
        }
        Ok(result["data"].take())
    }
    pub(super) async fn get(&self, path: &str, params: &str) -> Result<Value> {
        #[cfg(test)]
        if self.fixture.is_some() {
            return self.call(path, params, None).await;
        }
        // Retry only a read that failed in transport. Never replay an order,
        // cancellation, HTTP rejection, malformed payload or signed URL.
        let read = || async {
            let req = self.signed(path, params, None, Utc::now().timestamp_millis(), false)?;
            Ok::<_, anyhow::Error>(self.http.execute(req).await)
        };
        let gate = (self.venue == Venue::Gate).then(|| RequestInfo::new(path, self.demo));
        let response = match read().await? {
            Err(err) if err.is_timeout() || err.is_connect() || err.is_request() => {
                tokio::time::sleep(std::time::Duration::from_millis(240)).await;
                read().await?
            }
            other => other,
        };
        let res = response.map_err(|e| {
            let cause = if e.is_timeout() {
                "超时"
            } else {
                "连接中断"
            };
            anyhow::Error::new(ReadUnavailable(0)).context(format!(
                "{} 账户只读查询{cause}，未取得最新状态。请检查交易所网络连接",
                self.venue.id()
            ))
        })?;
        let status = res.status().as_u16();
        if matches!(status, 408 | 418 | 429 | 500 | 502 | 503 | 504) {
            let delay = res
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(match status {
                    418 => 120,
                    429 => 5,
                    _ => 0,
                });
            return Err(anyhow::Error::new(ReadUnavailable(delay)).context(format!(
                "{} 账户只读查询暂时失败（HTTP {status}）",
                self.venue.id()
            )));
        }
        self.decode(gate, res).await.map_err(|e| {
            if e.is::<InterruptedBody>() {
                e.context(ReadUnavailable(0))
            } else {
                e
            }
        })
    }
}
