//! An account subscription is exclusive to its task and credentials. Never
//! put private frames on the public market bus or propagate raw WS errors.
use super::{Billing, Entries, Proof, Venue, amount, number};
use crate::{
    exchange::public::Heartbeat,
    market::funding::{Notice, Pulse},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use ring::hmac;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use zeroize::Zeroizing;

fn hour(ms: i64) -> i64 {
    ms.div_euclid(3600000) * 3600
}
fn timely(ms: i64, now: i64) -> bool {
    ms > 0 && (now - 120_000..=now + 1000).contains(&ms)
}
fn hint(ms: i64, now: i64) -> Option<Pulse> {
    (timely(ms, now) && ms % 3600000 < 300000).then_some(Pulse {
        at: hour(ms),
        notice: Notice::Check,
    })
}

impl Billing {
    pub(super) fn login(&self, ms: i64) -> Result<Option<Value>> {
        let key = &self.api.keys;
        Ok(Some(match self.api.venue {
            Venue::Gate => {
                let user = self.api.gate_user.get().context("未核对资金费账户")?;
                let time = ms / 1000;
                let bytes = format!("channel=futures.balances&event=subscribe&time={time}");
                let tag = hmac::sign(
                    &hmac::Key::new(hmac::HMAC_SHA512, key.secret.as_bytes()),
                    bytes.as_bytes(),
                );
                json!({"channel":"futures.balances","event":"subscribe","time":time,"payload":[user.to_string()],
                       "auth":{"method":"api_key","KEY":key.key,"SIGN":hex::encode(tag.as_ref())}})
            }
            Venue::Okx | Venue::Bitget => {
                let (path, time) = if self.api.venue == Venue::Okx {
                    ("/users/self/verify", ms / 1000)
                } else {
                    ("/user/verify", ms)
                };
                let bytes = format!("{time}GET{path}");
                let tag = hmac::sign(
                    &hmac::Key::new(hmac::HMAC_SHA256, key.secret.as_bytes()),
                    bytes.as_bytes(),
                );
                json!({"op":"login","args":[{"apiKey":key.key,"passphrase":key.passphrase,"timestamp":time.to_string(),"sign":STANDARD.encode(tag.as_ref())}]})
            }
            Venue::Binance => return Ok(None),
        }))
    }

    async fn address(&self) -> Result<Zeroizing<String>> {
        let api = &self.api;
        let url = match (api.venue, api.demo) {
            (Venue::Gate, false) => "wss://fx-ws.gateio.ws/v4/ws/usdt",
            (Venue::Gate, true) => "wss://ws-testnet.gate.com/v4/ws/futures/usdt",
            (Venue::Bitget, false) => "wss://ws.bitget.com/v3/ws/private",
            (Venue::Bitget, true) => "wss://wspap.bitget.com/v3/ws/private",
            (Venue::Okx, false) => "wss://ws.okx.com/ws/v5/private",
            (Venue::Okx, true) => "wss://wspap.okx.com/ws/v5/private",
            // Never leak test credentials to a live stream. The authenticated
            // demo income endpoint is sufficient when no WS host is pinned.
            (Venue::Binance, true) => bail!("模拟账户仅核对资金流水"),
            (Venue::Binance, false) => {
                // Binance only accepts a listen key on the private socket.
                // The fixed endpoint renews an existing read-only subscription.
                // Never DELETE a key which another local client may also use.
                let route = format!("{}/fapi/v1/listenKey", api.host());
                let response = api
                    .http
                    .post(route)
                    .header("X-MBX-APIKEY", super::super::wire::auth(&api.keys.key)?)
                    .send()
                    .await
                    .map_err(|_| anyhow::anyhow!("未建立账户订阅"))?;
                ensure!(response.status().is_success(), "账户订阅不可用");
                let bytes = super::super::wire::read_body(response, 4096).await?;
                #[derive(serde::Deserialize)]
                struct Reply<'a> {
                    #[serde(rename = "listenKey")]
                    key: &'a str,
                }
                let r: Reply = serde_json::from_slice(&bytes)?;
                ensure!(
                    (16..=512).contains(&r.key.len())
                        && r.key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "无效的账户订阅"
                );
                return Ok(Zeroizing::new(format!(
                    "wss://fstream.binance.com/private/ws?listenKey={}&events=ACCOUNT_UPDATE",
                    r.key
                )));
            }
        };
        Ok(Zeroizing::new(url.to_string()))
    }
    pub(super) fn notice(&self, v: &Value, now: i64) -> Result<Option<Pulse>> {
        match self.api.venue {
            Venue::Gate => {
                if v["channel"] != "futures.balances"
                    || v["event"] != "update"
                    || !v["error"].is_null()
                {
                    return Ok(None);
                }
                let Some(uid) = self.api.gate_user.get() else {
                    return Ok(None);
                };
                let mut entries = Entries::default();
                let mut fallback = None;
                for row in v["result"].as_array().context("缺少账户推送明细")? {
                    if row["type"] != "fund"
                        || number(&row["user"]).and_then(|n| u64::try_from(n).ok()) != Some(*uid)
                    {
                        continue;
                    }
                    let Some(ms) =
                        number(&row["time_ms"]).or_else(|| number(&row["time"])?.checked_mul(1000))
                    else {
                        continue;
                    };
                    if !timely(ms, now) {
                        continue;
                    }
                    // Missing contract or currency can only trigger a scoped read.
                    if row["contract"].is_null() || row["currency"].is_null() {
                        fallback = hint(ms, now);
                        continue;
                    }
                    if row["contract"] != self.contract
                        || !row["currency"]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case("USDT"))
                    {
                        continue;
                    }
                    let change = amount(&row["change"])?;
                    if ms % 3600000 >= 300_000 || change == 0. {
                        fallback = Some(Pulse {
                            at: hour(ms),
                            notice: Notice::Check,
                        });
                        continue;
                    }
                    entries.credit(format!("{}:{:x}", ms, change.to_bits()), ms, change)?;
                }
                let Some(cash) = entries.cash(Proof::AccountPush)? else {
                    return Ok(fallback);
                };
                let notice = if cash.rows == 1 {
                    Notice::Credit(cash)
                } else {
                    Notice::Check
                };
                Ok(Some(Pulse {
                    at: hour(cash.posted_ms),
                    notice,
                }))
            }
            Venue::Binance => {
                if v["e"] != "ACCOUNT_UPDATE"
                    || v["a"]["m"] != "FUNDING_FEE"
                    || v["a"]["S"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s != self.contract)
                {
                    return Ok(None);
                }
                // Cross margin can report only an aggregate wallet change.
                Ok(number(&v["T"]).and_then(|ms| hint(ms, now)))
            }
            Venue::Okx => {
                if v["arg"]["channel"] != "balance_and_position" {
                    return Ok(None);
                }
                Ok(v["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r["eventType"] == "funding_fee")
                    .find_map(|r| hint(number(&r["pTime"])?, now)))
            }
            Venue::Bitget => {
                if v["arg"]["topic"] != "account"
                    || v["arg"]["instType"] != "UTA"
                    || !v["data"].is_array()
                {
                    return Ok(None);
                }
                // The UTA snapshot has balances, not the cause or fee amount.
                Ok(number(&v["ts"]).and_then(|t| hint(t, now)))
            }
        }
    }

    async fn connection(&self, tx: &mpsc::Sender<Pulse>) -> Result<()> {
        let cfg = WebSocketConfig::default()
            .max_frame_size(Some(256 * 1024))
            .max_message_size(Some(256 * 1024));
        let address = timeout(Duration::from_secs(8), self.address()).await??;
        let (mut ws, _) = timeout(
            Duration::from_secs(8),
            connect_async_with_config(address.as_str(), Some(cfg), true),
        )
        .await??;
        drop(address);
        let venue = self.api.venue;
        if let Some(v) = self.login(Utc::now().timestamp_millis())? {
            ws.send(Message::Text(v.to_string().into())).await?;
        }
        let mut authorized = venue == Venue::Binance;
        let mut ready = authorized;
        let deadline = Instant::now() + Duration::from_secs(12);
        let renewal = Instant::now() + Duration::from_secs(45 * 60);
        let mut heartbeat = Heartbeat::for_venue(venue);
        let mut last_check = 0;
        // A quiet wallet is normal. A connection on which even WS pongs
        // have disappeared must be replaced without waiting for TCP expiry.
        let mut alive = Instant::now() + Duration::from_secs(90);
        loop {
            let message = tokio::select! {
                _=sleep_until(alive)=>bail!("账户推送连接超时"),
                _=sleep_until(renewal),if venue==Venue::Binance=>return Ok(()),
                _=sleep_until(deadline),if !ready=>bail!("资金推送未就绪"),
                _=sleep_until(heartbeat.next)=>{ws.send(heartbeat.ping()?).await?;continue},
                row=ws.next()=>row,
            };
            let Some(msg) = message else { break };
            alive = Instant::now() + Duration::from_secs(90);
            match msg? {
                Message::Text(t) if t == "pong" => heartbeat.pong(),
                Message::Text(t) => {
                    let v: Value = serde_json::from_slice(t.as_bytes())?;
                    ensure!(
                        v["error"].is_null()
                            && v["event"] != "error"
                            && v["e"] != "listenKeyExpired",
                        "资金推送连接异常"
                    );
                    if !ready {
                        if !authorized
                            && v["event"] == "login"
                            && matches!(v["code"].as_str(), Some("0" | "00000"))
                        {
                            let arg = match venue {
                                Venue::Okx => json!({"channel":"balance_and_position"}),
                                Venue::Bitget => json!({"instType":"UTA","topic":"account"}),
                                _ => bail!("账户推送类型不符"),
                            };
                            ws.send(Message::Text(
                                json!({"op":"subscribe","args":[arg]}).to_string().into(),
                            ))
                            .await?;
                            authorized = true;
                        } else if v["event"] == "subscribe" {
                            ready = match venue {
                                Venue::Gate => {
                                    v["channel"] == "futures.balances"
                                        && v["result"]["status"] == "success"
                                }
                                Venue::Bitget => authorized && v["arg"]["topic"] == "account",
                                Venue::Okx => {
                                    authorized && v["arg"]["channel"] == "balance_and_position"
                                }
                                _ => false,
                            }
                        }
                        continue;
                    }
                    let now = Utc::now().timestamp_millis();
                    if let Some(pulse) = self.notice(&v, now)? {
                        if pulse.notice == Notice::Check {
                            if now - last_check < 2000 {
                                continue;
                            }
                            last_check = now;
                        }
                        tx.send(pulse)
                            .await
                            .map_err(|_| anyhow::anyhow!("账户订阅已关闭"))?;
                    }
                }
                Message::Ping(_) => ws.flush().await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        Ok(())
    }
    pub(crate) fn subscribe(&self, tx: mpsc::Sender<Pulse>) {
        if self.api.demo && self.api.venue == Venue::Binance {
            return;
        }
        #[cfg(test)]
        if self.api.fixture.is_some() {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let mut delay = 2;
            loop {
                let start = Instant::now();
                tokio::select! {
                    _=tx.closed()=>break,
                    _=this.connection(&tx)=>{}
                }
                if start.elapsed() > Duration::from_secs(60) {
                    delay = 2
                }
                tokio::select! {
                    _=tx.closed()=>break,
                    _=sleep(Duration::from_secs(delay))=>{},
                }
                delay = (delay * 2).min(120);
            }
        });
    }
}
