//! One read-only upstream per contract and timeframe. Only the latest
//! display frame is retained. Closing the last view drops the network work.
use super::{quotes, replay::check_range, tape};
use crate::{
    domain::{Bar, Instrument},
    exchange::public::{Feed, Heartbeat},
};
use anyhow::{Result, ensure};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{self, Instant},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[derive(Clone, Copy, Debug)]
pub struct Tick {
    pub bar: Bar,
    pub mode: &'static str,
    pub at: i64,
}
type Sender = watch::Sender<Option<Tick>>;
type Subscriptions = HashMap<(tokio::runtime::Id, String), std::sync::Weak<Sender>>;
static SUBS: LazyLock<Mutex<Subscriptions>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn subscribe(
    inst: Instrument,
    step: u32,
    sample: bool,
) -> Result<watch::Receiver<Option<Tick>>> {
    ensure!(
        matches!(step, 10 | 60 | 300 | 900 | 1800 | 3600 | 14400 | 86400),
        "该周期暂不提供实时 K 线"
    );
    let base = if step == 86400 && matches!(inst.exchange.as_str(), "okx" | "bitget") {
        14400
    } else {
        step
    };
    let feed = if sample {
        None
    } else {
        Some(Feed::new(&inst, base)?)
    };
    let key = (
        tokio::runtime::Handle::current().id(),
        crate::domain::fingerprint(&(&inst, step, sample))?,
    );
    let mut map = SUBS.lock().unwrap();
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(tx) = map
        .get(&key)
        .and_then(|s| s.upgrade())
        .filter(|tx| tx.receiver_count() > 0)
    {
        return Ok(tx.subscribe());
    }
    ensure!(map.len() < 64, "行情连接繁忙，请稍后重试");
    let (tx, rx) = watch::channel(None);
    let tx = std::sync::Arc::new(tx);
    map.insert(key, std::sync::Arc::downgrade(&tx));
    tokio::spawn(async move {
        let run = async {
            if let Some(feed) = feed {
                upstream(&tx, &feed, &inst, base, step).await
            } else {
                sample_loop(&tx, &inst.symbol, step).await
            }
        };
        tokio::select! {_=tx.closed()=>(),_=run=>()}
    });
    Ok(rx)
}

async fn sample_loop(tx: &Sender, symbol: &str, step: u32) {
    let width = i64::from(step);
    let mut timer = time::interval(Duration::from_secs(1));
    loop {
        timer.tick().await;
        let now = Utc::now().timestamp();
        let start = now / width * width;
        // Only the already-observed part of this synthetic interval.
        let mut bar = super::tape::sample_tail(symbol, start, now);
        bar.ts = start + width;
        tx.send_replace(Some(Tick {
            bar,
            mode: "sample",
            at: now,
        }));
    }
}

// Give the socket the first frame. Only fetch a REST tail if the stream
// has not supplied a fresh candle. History and trading have separate readers.
async fn upstream(tx: &Sender, feed: &Feed, inst: &Instrument, base: u32, step: u32) {
    let (sender, mut frames) = watch::channel(None);
    // Share the public print stream with the runner. The candle socket
    // supplies the exchange open and cumulative volume. Trades update the
    // forming price without fabricating volume or feeding the runner back.
    let mut prices = super::ticks::subscribe(inst, base).ok();
    let sockets = async {
        let mut failures = 0u32;
        loop {
            let start = Instant::now();
            let _ = socket(feed, &sender).await;
            if start.elapsed() > Duration::from_secs(30) {
                failures = 0;
            }
            time::sleep(super::recovery::socket_delay(failures)).await;
            failures = failures.saturating_add(1);
        }
    };
    let fallback = async {
        time::sleep(Duration::from_millis(1600)).await;
        let mut delay = 1;
        loop {
            let current = *sender.borrow();
            let at = Utc::now().timestamp();
            if current.is_none_or(|f: Tick| f.mode != "ws" || f.at < at - 6 || f.bar.ts <= at) {
                let load = async {
                    let response = quotes::live_tail(feed.tail_url()).await?;
                    feed.display_tail(&response, Utc::now().timestamp())
                };
                match time::timeout(Duration::from_secs(6), load).await {
                    Ok(Ok(Some(bar))) => {
                        // A socket frame may have won the race during the HTTP call.
                        if sender.borrow().as_ref().map(|t| t.at) == current.map(|t| t.at) {
                            sender.send_replace(Some(Tick {
                                bar,
                                mode: "rest",
                                at: Utc::now().timestamp(),
                            }));
                        }
                        delay = 2;
                    }
                    _ => delay = (delay * 2).min(12),
                }
            } else {
                delay = 1
            }
            time::sleep(Duration::from_secs(delay)).await;
        }
    };
    let forward = async {
        let mut prefix = None;
        let mut next_frame = Instant::now();
        loop {
            tokio::select! {
                r=frames.changed()=>if r.is_err(){break},
                _=async {
                    if let Some(rx)=prices.as_mut(){let _=rx.changed().await;}
                    else{std::future::pending::<()>().await}
                }=>{}
            }
            // Coalesce bursts before any expensive display aggregation.
            if next_frame > Instant::now() {
                time::sleep_until(next_frame).await;
            }
            next_frame = Instant::now() + Duration::from_millis(200);
            let Some(mut tick) = *frames.borrow_and_update() else {
                continue;
            };
            if base != step {
                let start = tick.at / i64::from(step) * i64::from(step);
                let until = tick.bar.ts - i64::from(base);
                if until < start {
                    continue;
                }
                if !matches!(prefix,Some((last,_)) if last==until) {
                    let Ok(rows) = quotes::bars(inst, base, start, until).await else {
                        continue;
                    };
                    if check_range(&rows, base, start, until).is_err() {
                        continue;
                    }
                    prefix = Some((until, rows));
                }
                if let Some((_, rows)) = &prefix {
                    tick.bar = tape::combine_tail(rows, tick.bar);
                    tick.bar.ts = start + i64::from(step);
                }
            }
            let now = Utc::now().timestamp_millis();
            if let Some(price) = prices
                .as_mut()
                .and_then(|rx| rx.borrow_and_update().clone())
                && (0..2000).contains(&(now - price.ms))
                && let Some(trades) = price.bar(step)
                && trades.ts >= tick.at
                && trades.ts < tick.bar.ts
                && trades.ts >= tick.bar.ts - i64::from(step)
            {
                tick.bar.close = trades.close;
                tick.bar.high = tick.bar.high.max(trades.high);
                tick.bar.low = tick.bar.low.min(trades.low);
                tick.at = trades.ts;
                tick.mode = "ws";
            }
            if tick.bar.ts > now / 1000 {
                tx.send_replace(Some(tick));
            }
        }
    };
    tokio::select! {_=sockets=>(),_=fallback=>(),_=forward=>()}
}

async fn socket(feed: &Feed, tx: &Sender) -> Result<()> {
    let (url, subscription) = feed.socket(Utc::now().timestamp());
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(512 * 1024))
        .max_frame_size(Some(512 * 1024));
    let (mut ws, _) = time::timeout(
        Duration::from_secs(7),
        connect_async_with_config(url, Some(cfg), true),
    )
    .await??;
    if let Some(request) = subscription {
        ws.send(Message::Text(request.to_string().into())).await?;
    }
    let mut heartbeat = Heartbeat::new(feed);
    let mut deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let item = tokio::select! {
            _=time::sleep_until(deadline)=>anyhow::bail!("行情连接超时"),
            _=time::sleep_until(heartbeat.next)=>{ws.send(heartbeat.ping()?).await?;continue;},
            item=ws.next()=>item
        };
        let Some(item) = item else { break };
        deadline = Instant::now() + Duration::from_secs(40);
        match item? {
            Message::Text(txt) => {
                if txt == "pong" {
                    heartbeat.pong();
                    continue;
                }
                let now = Utc::now().timestamp();
                if let Some(bar) = feed.socket_bar(txt.as_bytes(), now)? {
                    tx.send_replace(Some(Tick {
                        bar,
                        mode: "ws",
                        at: now,
                    }));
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
    use crate::workbench::tape::Source;
    #[tokio::test]
    async fn subscriptions_share_one_stream_until_the_last_view_leaves() -> Result<()> {
        let inst = Source::Sample.instrument("gate", "SOL_USDT").await?;
        let mut first = subscribe(inst.clone(), 300, true)?;
        let mut next = subscribe(inst.clone(), 300, true)?;
        assert!(first.same_channel(&next));
        assert!(!subscribe(inst.clone(), 60, true)?.same_channel(&next));
        assert!(subscribe(inst.clone(), 0, true).is_err());
        time::timeout(Duration::from_secs(2), first.changed()).await??;
        drop(first);
        let tick = next.borrow_and_update().unwrap();
        assert_eq!(tick.mode, "sample");
        assert!(tick.bar.ts > tick.at && tick.bar.ts <= tick.at + 300);
        tick.bar.validate(300)?;
        let key = (
            tokio::runtime::Handle::current().id(),
            crate::domain::fingerprint(&(&inst, 300u32, true))?,
        );
        let old = SUBS.lock().unwrap()[&key].clone();
        drop(next);
        time::timeout(Duration::from_secs(2), async {
            while old.strong_count() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }
}
