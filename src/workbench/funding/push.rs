//! Public hints are shared only by simulations and signal models. A ticker's
//! current/next/forecast rate is never evidence of a completed settlement.
use super::{
    Duration, Instant, Instrument, MarketFeed, Notice, Pulse, Utc, mpsc, sleep_until, timeout,
};
use crate::{
    exchange::{public::Heartbeat, venue::Venue},
    market::funding::{Rate, boundary},
};
use anyhow::{Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::sync::watch;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

type Bus = watch::Sender<Option<Pulse>>;
type Streams = HashMap<(tokio::runtime::Id, String, String), Weak<Bus>>;
static STREAMS: LazyLock<Mutex<Streams>> = LazyLock::new(Default::default);

fn shared(inst: &Instrument) -> watch::Receiver<Option<Pulse>> {
    // A weak slot cannot keep a dead producer alive after runtime shutdown.
    let key = (
        tokio::runtime::Handle::current().id(),
        inst.exchange.clone(),
        inst.symbol.clone(),
    );
    let mut map = STREAMS.lock().expect("public stream registry");
    map.retain(|_, bus| bus.strong_count() != 0);
    if let Some(bus) = map.get(&key).and_then(Weak::upgrade) {
        return bus.subscribe();
    }
    let (sender, rx) = watch::channel(None);
    let sender = Arc::new(sender);
    map.insert(key.clone(), Arc::downgrade(&sender));
    let inst = inst.clone();
    tokio::spawn(async move {
        let mut failures = 0u32;
        loop {
            let start = Instant::now();
            tokio::select! {
                _=sender.closed()=>{},
                _=connection(&inst,&sender)=>{
                    if start.elapsed()>Duration::from_secs(60){failures=0}
                    let wait=crate::workbench::recovery::socket_delay(failures);
                    failures=failures.saturating_add(1);
                    eprintln!("market_socket venue={} symbol={} channel=funding attempt={failures} retry_ms={}",inst.exchange,inst.symbol,wait.as_millis());
                    tokio::select!{
                        _=sender.closed()=>{},
                        _=tokio::time::sleep(wait)=>{},
                    }
                }
            }
            // Recheck under the registration lock in case the last listener
            // disappeared while a new strategy was attaching to this stream.
            let mut map = STREAMS.lock().expect("public stream registry");
            if sender.is_closed() {
                map.remove(&key);
                break;
            }
        }
    });
    rx
}

pub(super) fn subscribe(inst: &Instrument, tx: mpsc::Sender<Pulse>) {
    let mut rx = shared(inst);
    tokio::spawn(async move {
        loop {
            let event = *rx.borrow_and_update();
            if let Some(pulse) = event
                && tx.send(pulse).await.is_err()
            {
                break;
            }
            tokio::select! {
                _=tx.closed()=>break,
                r=rx.changed()=>if r.is_err(){break}
            }
        }
    });
}

fn integer(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

struct Listener {
    venue: Venue,
    symbol: String,
    next: Option<i64>,
    rolled: Option<i64>,
    last: Option<Pulse>,
}

impl Listener {
    fn new(inst: &Instrument) -> Result<Self> {
        let venue = inst.exchange.parse::<Venue>()?;
        Ok(Self {
            venue,
            symbol: venue.contract(&inst.symbol)?,
            next: None,
            rolled: None,
            last: None,
        })
    }
    fn socket(&self, inst: &Instrument) -> Result<(String, Option<Value>)> {
        let (url, mut args) = MarketFeed::new(inst, 60)?.mark_socket(Utc::now().timestamp())?;
        if let Some(v) = args.as_mut() {
            match self.venue {
                Venue::Okx => v["args"][0]["channel"] = json!("funding-rate"),
                Venue::Bitget => v["args"][0]["topic"] = json!("funding-rate"),
                _ => {}
            }
        }
        Ok((url, args))
    }
    fn observe(&mut self, v: &Value, now: i64) -> Option<Pulse> {
        let id = &self.symbol;
        let (ms, next, settled) = match self.venue {
            Venue::Gate => {
                if v["channel"] != "futures.tickers"
                    || v["event"] != "update"
                    || !v["result"].as_array()?.iter().any(|r| r["contract"] == *id)
                {
                    return None;
                }
                (
                    integer(&v["time_ms"]).or_else(|| integer(&v["time"])?.checked_mul(1000))?,
                    None,
                    None,
                )
            }
            Venue::Binance => {
                if v["e"] != "markPriceUpdate" || v["s"] != *id {
                    return None;
                }
                (integer(&v["E"])?, integer(&v["T"]), None)
            }
            Venue::Okx => {
                if v["arg"]["channel"] != "funding-rate" || v["arg"]["instId"] != *id {
                    return None;
                }
                let r = v["data"].as_array()?.iter().find(|r| r["instId"] == *id)?;
                (
                    integer(&r["ts"])?,
                    integer(&r["fundingTime"]),
                    (r["settState"] == "settled").then_some(&r["settFundingRate"]),
                )
            }
            Venue::Bitget => {
                let arg = &v["arg"];
                if arg["topic"] != "funding-rate"
                    || arg["instType"] != "usdt-futures"
                    || arg["symbol"] != *id
                {
                    return None;
                }
                let r = v["data"].as_array()?.iter().find(|r| r["symbol"] == *id)?;
                let ts = integer(&v["ts"])?;
                let next = integer(&r["nextUpdate"])?;
                let hours = integer(&r["fundingRateInterval"])?;
                let matches = (1..=24).contains(&hours) && (ts / 3600000 + hours) * 3600000 == next;
                (ts, Some(next), matches.then_some(&r["lastFundingRate"]))
            }
        };
        if !(now - 120_000..=now + 1000).contains(&ms) {
            return None;
        }
        let at = ms.div_euclid(3600000) * 3600;
        if let Some(t) = next
            && t % 3600000 == 0
            && (at..=at + 86400).contains(&(t / 1000))
        {
            if self.next == Some(at) && t / 1000 > at {
                self.rolled = Some(at)
            }
            self.next = Some(t / 1000);
        }
        let mut notice = Notice::Check;
        if self.rolled == Some(at)
            && let Some(r) = settled
            && let Some(value) = r.as_f64().or_else(|| r.as_str()?.parse().ok())
            && (-1.0..=1.).contains(&value)
        {
            notice = Notice::Settled(Rate {
                posted: at,
                value,
                mark: None,
            });
        }
        let pulse = Pulse { at, notice };
        // A check can be upgraded by a settled frame. Suppress duplicates,
        // stale replays and subsequent ticker updates during the same hour.
        if !boundary(at)
            || ms % 3600000 > 300_000
            || self.last.is_some_and(|p| {
                p.at > at || (p.at == at && (p.notice != Notice::Check || p == pulse))
            })
        {
            return None;
        }
        self.last = Some(pulse);
        Some(pulse)
    }
}

async fn connection(inst: &Instrument, tx: &Bus) -> Result<()> {
    let mut feed = Listener::new(inst)?;
    let (url, args) = feed.socket(inst)?;
    let cfg = WebSocketConfig::default()
        .max_frame_size(Some(256 * 1024))
        .max_message_size(Some(256 * 1024));
    let (mut ws, _) = timeout(
        Duration::from_secs(10),
        connect_async_with_config(url, Some(cfg), true),
    )
    .await??;
    if let Some(v) = args {
        ws.send(Message::Text(v.to_string().into())).await?;
    }
    let mut heartbeat = Heartbeat::for_venue(feed.venue);
    let mut deadline = Instant::now() + Duration::from_secs(150);
    loop {
        let row = tokio::select! {
            _=sleep_until(deadline)=>anyhow::bail!("资金费行情连接中断"),
            _=sleep_until(heartbeat.next)=>{ws.send(heartbeat.ping()?).await?;continue},
            next=ws.next()=>next,
        };
        let Some(row) = row else { break };
        match row? {
            Message::Text(t) if t == "pong" => heartbeat.pong(),
            Message::Text(t) => {
                let value: Value = serde_json::from_slice(t.as_bytes())?;
                ensure!(
                    value["error"].is_null() && value["event"] != "error",
                    "资金费行情未订阅"
                );
                deadline = Instant::now() + Duration::from_secs(150);
                if let Some(pulse) = feed.observe(&value, Utc::now().timestamp_millis()) {
                    tx.send_replace(Some(pulse));
                }
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::funding::tests::inst;
    const AT: i64 = 1704067200;
    #[test]
    fn public_stream_fan_out_is_scoped_to_an_active_runtime() -> Result<()> {
        let a = tokio::runtime::Builder::new_current_thread().build()?;
        let b = tokio::runtime::Builder::new_current_thread().build()?;
        let first = {
            let _guard = a.enter();
            let rx = shared(&inst("gate"));
            assert!(rx.same_channel(&shared(&inst("gate"))));
            assert!(!rx.same_channel(&shared(&inst("okx"))));
            rx
        };
        let second = {
            let _guard = b.enter();
            shared(&inst("gate"))
        };
        assert!(!first.same_channel(&second));
        drop(a);
        assert!(first.has_changed().is_err() && second.has_changed().is_ok());
        drop(b);
        assert!(second.has_changed().is_err());
        Ok(())
    }
    #[test]
    fn never_use_forecasts_or_uncorrelated_last_rates() -> Result<()> {
        let ms = AT * 1000;
        let mut b = Listener::new(&inst("binance"))?;
        let tick = json!({"e":"markPriceUpdate","s":"ETHUSDT","r":"0.98","E":ms,"T":ms+28800000});
        assert_eq!(b.observe(&tick, ms).unwrap().notice, Notice::Check);
        assert_eq!(b.observe(&tick, ms), None);
        let mut g = Listener::new(&inst("gate"))?;
        let tick = json!({"channel":"futures.tickers","event":"update","time_ms":ms,"result":[{"contract":"ETH_USDT","funding_rate":0.6}]});
        assert!(g.observe(&tick, ms + 200000).is_none());
        assert_eq!(g.observe(&tick, ms).unwrap().notice, Notice::Check);
        for name in ["okx", "bitget"] {
            let mut a = Listener::new(&inst(name))?;
            let frame = |ts: i64, t: i64, status: &str| {
                if name == "okx" {
                    json!({"arg":{"channel":"funding-rate","instId":"ETH-USDT-SWAP"},
                        "data":[{"ts":ts.to_string(),"instId":"ETH-USDT-SWAP","settState":status,"fundingTime":t,
                        "settFundingRate":"-0.00004321","fundingRate":"0.45"}]})
                } else {
                    json!({"arg":{"topic":"funding-rate","instType":"usdt-futures","symbol":"ETHUSDT"},"ts":ts,
                        "data":[{"symbol":"ETHUSDT","fundingRateInterval":"8","nextUpdate":t,
                        "lastFundingRate":"-0.00004321","fundingRate":"0.45"}]})
                }
            };
            let t = frame(ms + 800, ms + 28800000, "settled");
            assert_eq!(
                Listener::new(&inst(name))?
                    .observe(&t, ms + 800)
                    .unwrap()
                    .notice,
                Notice::Check
            );
            assert!(
                a.observe(&frame(ms - 800, ms, "settled"), ms - 800)
                    .is_none()
            );
            if name == "okx" {
                assert_eq!(
                    a.observe(&frame(ms + 300, ms + 28800000, "processing"), ms + 300)
                        .unwrap()
                        .notice,
                    Notice::Check
                );
            }
            assert_eq!(
                a.observe(&t, ms + 800).unwrap(),
                Pulse {
                    at: AT,
                    notice: Notice::Settled(Rate {
                        posted: AT,
                        value: -0.00004321,
                        mark: None
                    })
                }
            );
            assert_eq!(a.observe(&t, ms + 800), None);
        }
        Ok(())
    }

    // Only public connections. Verify an actual data frame rather than a
    // successful handshake; no timing assumption about the current cutoff.
    #[tokio::test]
    #[ignore = "unsigned public funding subscriptions, no accounts"]
    async fn public_funding_streams_deliver_data() -> Result<()> {
        let futures = ["gate", "binance", "okx", "bitget"].map(|name| async move {
            let verify = async {
                let i = inst(name);
                let mut f = Listener::new(&i)?;
                let (url, args) = f.socket(&i)?;
                let (mut ws, _) = connect_async_with_config(url, None, true).await?;
                if let Some(frame) = args {
                    ws.send(Message::Text(frame.to_string().into())).await?
                }
                let mut h = Heartbeat::for_venue(f.venue);
                loop {
                    let msg = tokio::select! {
                        _=sleep_until(h.next)=>{ws.send(h.ping()?).await?;continue},
                        row=ws.next()=>row,
                    };
                    let Some(msg) = msg else {
                        anyhow::bail!("stream stopped")
                    };
                    match msg? {
                        Message::Text(t) if t == "pong" => h.pong(),
                        Message::Text(t) => {
                            let v: Value = serde_json::from_slice(t.as_bytes())?;
                            ensure!(
                                v["error"].is_null() && v["event"] != "error",
                                "subscription refused"
                            );
                            let ok = match f.venue {
                                Venue::Gate => {
                                    v["event"] == "update" && v["result"][0]["contract"] == f.symbol
                                }
                                Venue::Binance => v["e"] == "markPriceUpdate" && v["s"] == f.symbol,
                                Venue::Okx => {
                                    v["arg"]["channel"] == "funding-rate"
                                        && v["data"][0]["instId"] == f.symbol
                                }
                                Venue::Bitget => {
                                    v["arg"]["topic"] == "funding-rate"
                                        && v["data"][0]["symbol"] == f.symbol
                                }
                            };
                            if ok {
                                let _ = f.observe(&v, Utc::now().timestamp_millis());
                                if f.venue != Venue::Gate {
                                    ensure!(f.next.is_some(), "missing next funding timestamp")
                                }
                                return Ok::<_, anyhow::Error>(());
                            }
                        }
                        Message::Ping(_) => ws.flush().await?,
                        _ => {}
                    }
                }
            };
            let result = timeout(Duration::from_secs(105), verify).await;
            eprintln!("{name} ETH_USDT public socket {result:?}");
            matches!(result, Ok(Ok(())))
        });
        let results = futures_util::future::join_all(futures).await;
        assert!(results.into_iter().all(|v| v));
        Ok(())
    }
}
