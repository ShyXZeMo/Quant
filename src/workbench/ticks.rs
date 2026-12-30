//! Shared public trade fan-out. Feed every trade to the OHLCV accumulator,
//! publish coalesced candles for the UI and ordered prints for fill windows.
//! A partial window after (re)connecting is usable for display only.
use super::replay::Research;
use crate::{
    domain::{Bar, Instrument, fingerprint},
    exchange::public::{
        Feed, Heartbeat,
        precision::Mark,
        trades::{Print, TradeUpdate},
    },
    strategy::Strategy,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    time::{self, Instant},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

const WINDOWS: [u32; 8] = [10, 60, 300, 900, 1800, 3600, 14400, 86400];
const MAX_AGE_MS: i64 = 2000;
pub(super) const CLOSE_LAG_MS: i64 = 180;
type Producer = watch::Sender<Option<Arc<Snapshot>>>;
#[derive(Clone, Copy, Debug)]
enum MarkEvent {
    Quote(Mark),
    // A same-price observation can only refresh the freshness proof.
    // Never deliver it as an extra trigger to a trading strategy.
    Confirmation(Mark),
}
struct Channel {
    latest: Producer,
    prints: broadcast::Sender<Option<TradeUpdate>>,
    marks: broadcast::Sender<MarkEvent>,
}
// A spawned socket cannot survive the runtime that owns it. Keep fan-out
// inside that lifetime so shutting down one worker never closes another.
type Channels = HashMap<(tokio::runtime::Id, String), Weak<Channel>>;
static CHANNELS: LazyLock<Mutex<Channels>> = LazyLock::new(Default::default);

pub(super) fn cadence(run: &Research, strategy: &Strategy) -> Option<u32> {
    run.execution_clock(strategy).evaluation.milliseconds()
}

#[derive(Clone)]
pub(super) struct Snapshot {
    // A watch channel may coalesce None and the first fresh frame. This
    // identity survives even when two sessions verify the same prefix.
    connection: u64,
    since: i64,
    pub ms: i64,
    received_ms: i64,
    frames: [Option<Bar>; WINDOWS.len()],
}

impl Snapshot {
    pub fn bar(&self, step: u32) -> Option<Bar> {
        self.frames[WINDOWS.iter().position(|n| *n == step)?]
    }
    fn eligible(&self, step: u32, cursor: i64, last: i64, now: i64) -> Option<Bar> {
        let mut bar = self.bar(step)?;
        if self.ms <= last
            || self.since > cursor * 1000
            || bar.ts < i64::from(step).max(cursor)
            || bar.ts >= cursor + i64::from(step)
            || !(0..=MAX_AGE_MS).contains(&(now - self.ms))
            || now >= (cursor + i64::from(step)) * 1000
        {
            return None;
        }
        bar.visible_at = Some(now / 1000);
        Some(bar)
    }
}

struct Accumulator {
    latest: Snapshot,
    ids: HashSet<u64>,
    order: VecDeque<u64>,
}
impl Accumulator {
    fn new(since: i64) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            latest: Snapshot {
                connection: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                since,
                ms: 0,
                received_ms: 0,
                frames: [None; WINDOWS.len()],
            },
            ids: HashSet::new(),
            order: VecDeque::new(),
        }
    }
    // Only an overlap-verified prefix may bypass the live age check.
    // Historical events are never published to the execution clock.
    fn with_prefix(start: i64, rows: Vec<Print>) -> Self {
        let mut stream = Self::new(start);
        for trade in rows {
            stream.append(trade);
        }
        stream
    }
    fn push(&mut self, trade: Print, now: i64) -> Result<bool> {
        if self.ids.contains(&trade.id) || trade.ms < self.latest.since {
            return Ok(false);
        }
        // Losing continuity is safer than using a partial volume or an
        // out-of-order close as a trigger. Re-arm at the next full window.
        ensure!(
            trade.ms >= self.latest.ms && trade.ms <= now + MAX_AGE_MS && trade.ms >= now - 15000,
            "逐笔时间倒退或行情过期"
        );
        self.append(trade);
        self.latest.received_ms = now;
        Ok(true)
    }
    fn append(&mut self, trade: Print) {
        if self.order.len() == 8192
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
        self.ids.insert(trade.id);
        self.order.push_back(trade.id);
        self.latest.ms = trade.ms;
        let bar = Bar {
            ts: trade.ms / 1000,
            open: trade.price,
            close: trade.price,
            low: trade.price,
            high: trade.price,
            volume: trade.volume,
            ..Default::default()
        };
        for (slot, step) in self.latest.frames.iter_mut().zip(WINDOWS) {
            let width = i64::from(step);
            match slot {
                Some(prev) if prev.ts / width == bar.ts / width => prev.extend(bar),
                _ => *slot = Some(bar),
            }
        }
    }
}

// A small positive exchange clock offset must not make every new trade
// miss its only evaluation. Keep one snapshot per future millisecond and
// publish the latest due one, including when the market goes quiet.
#[derive(Default)]
struct Pending(VecDeque<Snapshot>);
impl Pending {
    fn push(&mut self, snapshot: Snapshot) {
        if self.0.back().is_some_and(|prev| prev.ms == snapshot.ms) {
            self.0.pop_back();
        }
        self.0.push_back(snapshot);
        if self.0.len() > MAX_AGE_MS as usize + 1 {
            self.0.pop_front();
        }
    }
    fn publish_due(&mut self, now: i64, tx: &Producer) -> Option<Instant> {
        let mut latest = None;
        while self.0.front().is_some_and(|row| row.ms <= now) {
            latest = self.0.pop_front();
        }
        if let Some(row) = latest {
            tx.send_replace(Some(Arc::new(row)));
        }
        self.0.front().map(|next| {
            Instant::now() + Duration::from_millis((next.ms - now).min(MAX_AGE_MS) as u64)
        })
    }
}

pub(super) type Receiver = watch::Receiver<Option<Arc<Snapshot>>>;
pub(super) fn subscribe(inst: &Instrument, step: u32) -> Result<Receiver> {
    Ok(channel(inst, step, false)?.0)
}

mod raw;
mod window;
pub(super) use raw::{Raw, raw};
pub(super) use window::{Stream, Window};

fn channel(inst: &Instrument, step: u32, precision: bool) -> Result<(Receiver, Arc<Channel>)> {
    let feed = Feed::new(inst, 60)?;
    let key = (
        tokio::runtime::Handle::current().id(),
        fingerprint(&(inst, precision))?,
    );
    let mut channels = CHANNELS.lock().unwrap();
    channels.retain(|_, tx| tx.strong_count() > 0);
    if let Some(tx) = channels
        .get(&key)
        .and_then(Weak::upgrade)
        .filter(|tx| tx.latest.receiver_count() != 0)
    {
        return Ok((tx.latest.subscribe(), tx));
    }
    ensure!(channels.len() < 128, "逐笔行情订阅过多");
    let (tx, rx) = watch::channel(None);
    let hub = Arc::new(Channel {
        latest: tx,
        prints: broadcast::channel(if precision { 16384 } else { 1 }).0,
        marks: broadcast::channel(if precision { 2048 } else { 1 }).0,
    });
    let tx = hub.clone();
    channels.insert(key, Arc::downgrade(&tx));
    let gate = inst.exchange == "gate";
    let (venue, symbol) = (inst.exchange.clone(), inst.symbol.clone());

    tokio::spawn(async move {
        let mut failures = 0u32;
        loop {
            let began = Instant::now();
            let exit = tokio::select! {
                _ = tx.latest.closed() => break,
                result=socket(&feed,&tx.latest,&tx.prints,gate,step,precision.then_some(&tx.marks)) => result,
            };
            let last = tx.latest.send_replace(None).map(|v| v.ms);
            let _ = tx.prints.send(None);
            if began.elapsed() >= Duration::from_secs(25) {
                failures = 0;
            }
            let wait = super::recovery::socket_delay(failures);
            let reason = match exit {
                Ok(()) => "peer_closed",
                Err(e) if e.is::<time::error::Elapsed>() => "connect_timeout",
                Err(e) if e.is::<tokio_tungstenite::tungstenite::Error>() => "socket_io",
                Err(e) if e.to_string().contains("超时") => "heartbeat_timeout",
                Err(_) => "invalid_frame",
            };
            eprintln!(
                "market_socket venue={venue} symbol={symbol} precision={precision} at_ms={} last_ms={last:?} connected_ms={} reason={reason} attempt={} retry_ms={}",
                Utc::now().timestamp_millis(),
                began.elapsed().as_millis(),
                failures + 1,
                wait.as_millis()
            );
            failures = failures.saturating_add(1);
            tokio::select! {_=tx.latest.closed()=>break,_=time::sleep(wait)=>{}}
        }
    });
    Ok((rx, hub))
}

async fn socket(
    feed: &Feed,
    tx: &Producer,
    prints: &broadcast::Sender<Option<TradeUpdate>>,
    gate: bool,
    step: u32,
    marks: Option<&broadcast::Sender<MarkEvent>>,
) -> Result<()> {
    // OKX and Binance expose marks on distinct subscriptions. Do not let a
    // trade-only socket conceal a broken mark feed or vice versa.
    let trades = trade_socket(feed, tx, prints, gate, step, marks);
    if let Some(marks) = marks.filter(|_| !gate) {
        tokio::select! {
            result=trades=>result,
            result=mark_socket(feed,marks)=>result,
        }
    } else {
        trades.await
    }
}

async fn mark_socket(feed: &Feed, marks: &broadcast::Sender<MarkEvent>) -> Result<()> {
    let (url, subscription) = feed.mark_socket(Utc::now().timestamp())?;
    let cfg = WebSocketConfig::default()
        .max_frame_size(Some(256 * 1024))
        .max_message_size(Some(256 * 1024));
    let (mut ws, _) = time::timeout(
        Duration::from_secs(8),
        connect_async_with_config(url, Some(cfg), true),
    )
    .await??;
    if let Some(sub) = subscription {
        ws.send(Message::Text(sub.to_string().into())).await?;
    }
    let mut heartbeat = Heartbeat::new(feed);
    let mut deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let item = tokio::select! {
            _=time::sleep_until(deadline)=>anyhow::bail!("标记价更新超时"),
            _=time::sleep_until(heartbeat.next)=>{ws.send(heartbeat.ping()?).await?;continue;},
            r=ws.next()=>r,
        };
        let Some(item) = item else { break };
        match item? {
            Message::Text(t) if t == "pong" => heartbeat.pong(),
            Message::Text(t) => {
                if let Some(mark) = feed.mark(t.as_bytes(), Utc::now().timestamp_millis())? {
                    let _ = marks.send(MarkEvent::Quote(mark));
                    deadline = Instant::now() + Duration::from_secs(6);
                }
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

async fn trade_socket(
    feed: &Feed,
    tx: &Producer,
    prints: &broadcast::Sender<Option<TradeUpdate>>,
    gate: bool,
    step: u32,
    marks: Option<&broadcast::Sender<MarkEvent>>,
) -> Result<()> {
    let (url, subscription) = feed.trades_socket(Utc::now().timestamp());
    let mut req = url.into_client_request()?;
    if gate {
        req.headers_mut()
            .insert("X-Gate-Size-Decimal", "1".parse()?);
    }
    let cfg = WebSocketConfig::default()
        .max_frame_size(Some(1024 * 1024))
        .max_message_size(Some(1024 * 1024));
    let (mut ws, _) = time::timeout(
        Duration::from_secs(8),
        connect_async_with_config(req, Some(cfg), true),
    )
    .await??;
    if let Some(sub) = subscription {
        ws.send(Message::Text(sub.to_string().into())).await?;
    }
    if marks.is_some() && gate {
        let now = Utc::now().timestamp();
        let (_, request) = feed.mark_socket(now)?;
        if let Some(req) = request {
            ws.send(Message::Text(req.to_string().into())).await?;
        }
        ws.send(Message::Text(
            feed.gate_mark_subscription(now)?.to_string().into(),
        ))
        .await?;
    }
    let mut gate_quote: Option<Mark> = None;
    let mut accumulator = None;
    let mut bootstrap = marks.is_none();
    let mut publish_after = 0;
    let mut pending = Pending::default();
    let mut heartbeat = Heartbeat::new(feed);
    // A half-open socket may still receive control frames or trades. In
    // precision mode renew the deadline only on a fresh mark. This leaves
    // time to reconnect and verify the overlapping trades before a close
    // has to reject a missing mark.
    // An unchanged Gate ticker can legitimately pause for over five
    // seconds. Keep a reconnect margin inside the independent 15 s
    // mark freshness check. Trades alone do not refresh this timer.
    let idle = Duration::from_secs(if gate && marks.is_some() { 10 } else { 40 });
    // An active ticker or pong cannot vouch for the trade subscription.
    // Quiet contracts may reconnect, but still require an overlap.
    let trade_idle = Duration::from_secs(if marks.is_some() { 15 } else { 40 });
    let mut trade_deadline = Instant::now() + trade_idle;
    let mut deadline = Instant::now() + idle;
    loop {
        let wake = pending.publish_due(Utc::now().timestamp_millis(), tx);
        let incoming = tokio::select! {
            _=time::sleep_until(deadline)=>anyhow::bail!("逐笔行情心跳超时"),
            _=time::sleep_until(trade_deadline)=>anyhow::bail!("逐笔成交更新超时"),
            _=time::sleep_until(heartbeat.next)=>{ws.send(heartbeat.ping()?).await?;continue;},
            _=time::sleep_until(wake.unwrap_or(deadline)), if wake.is_some()=>continue,
            msg=ws.next()=>msg
        };
        let Some(item) = incoming else { break };
        if !gate || marks.is_none() {
            deadline = Instant::now() + idle;
        }
        match item? {
            Message::Text(text) if text == "pong" => heartbeat.pong(),
            Message::Text(text) => {
                let now = Utc::now().timestamp_millis();
                if let Some(tx) = marks.filter(|_| gate) {
                    if text.contains("futures.tickers") {
                        if let Some(row) = feed.mark(text.as_bytes(), now)? {
                            gate_quote = Some(row);
                            deadline = Instant::now() + idle;
                            let _ = tx.send(MarkEvent::Quote(row));
                        }
                        continue;
                    }
                    if text.contains("futures.candlesticks") {
                        if let Some(row) = feed.gate_mark_confirmation(text.as_bytes(), now)
                            && gate_quote.is_some_and(|q| q.ms < row.ms && q.price == row.price)
                        {
                            gate_quote = Some(row);
                            // Allow jitter between two 10 s publications. Each
                            // consumer still enforces its own 15 s age limit.
                            deadline = Instant::now() + Duration::from_secs(12);
                            let _ = tx.send(MarkEvent::Confirmation(row));
                        }
                        continue;
                    }
                }
                let batch = feed.trades(text.as_bytes())?;
                // The first batch of a reconnected stream was sent before we
                // received its acknowledgement. Retain the fresh overlap for
                // the reconnect overlap. Charts still bootstrap separately.
                let stream = accumulator.get_or_insert_with(|| {
                    Accumulator::new(if marks.is_some() { now - 15000 } else { now })
                });
                if bootstrap && let Some(first) = batch.iter().find_map(TradeUpdate::market) {
                    bootstrap = false;
                    if let Ok(Some((start, rows))) =
                        feed.trade_prefix(first, step, stream.latest.since).await
                    {
                        *stream = Accumulator::with_prefix(start, rows);
                        publish_after = Utc::now().timestamp_millis().max(first.ms);
                    }
                }
                let mut changed = false;
                for update in batch {
                    match update {
                        TradeUpdate::Market(trade) => {
                            if !stream.push(trade, now)? {
                                continue;
                            }
                            changed = true;
                            trade_deadline = Instant::now() + trade_idle;
                        }
                        TradeUpdate::Internal { ms, .. } => {
                            if marks.is_none() || !(now - 15000..=now + MAX_AGE_MS).contains(&ms) {
                                continue;
                            }
                        }
                    }
                    let _ = prints.send(Some(update));
                }
                if changed && stream.latest.ms > publish_after {
                    pending.push(stream.latest.clone());
                }
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

pub(super) enum Event {
    Check,
    Close,
    Price(Bar, i64),
}
pub(super) struct Clock {
    instrument: Option<Instrument>,
    disconnected: bool,
    stale: Option<i64>,
    connection: Option<u64>,
    feed: Option<Receiver>,
    next: Instant,
    spacing: Duration,
    last: i64,
    armed_ms: i64,
    step: u32,
}

impl Clock {
    pub fn new(inst: &Instrument, run: &Research, strategy: &Strategy) -> Result<Self> {
        let ms = cadence(run, strategy);
        ensure!(matches!(ms, None | Some(20 | 200)), "盘中评估周期无效");
        let feed = ms
            .map(|_| subscribe(inst, run.sample_seconds))
            .transpose()?;
        let armed_ms = Utc::now().timestamp_millis();
        Ok(Self {
            instrument: feed.as_ref().map(|_| inst.clone()),
            disconnected: false,
            stale: None,
            connection: None,
            feed,
            next: Instant::now(),
            spacing: Duration::from_millis(ms.unwrap_or(200).into()),
            last: armed_ms,
            armed_ms,
            step: run.sample_seconds,
        })
    }
    /// The slower, verified close path remains active during reconnects.
    pub fn notice(&self, cursor: i64) -> Option<&'static str> {
        let feed = self.feed.as_ref()?;
        let value = feed.borrow();
        match value.as_ref() {
            None => Some("connecting"),
            Some(row) if row.since > cursor * 1000 => Some("aligning"),
            Some(row)
                if self.last <= self.armed_ms
                    || self.last < cursor * 1000
                    || Utc::now().timestamp_millis() - row.ms > MAX_AGE_MS =>
            {
                Some("idle")
            }
            _ => Some("streaming"),
        }
    }
    pub fn take_interruption(&mut self, cursor: i64) -> Option<(&'static str, i64)> {
        // Also check on a close that wins the race with a reconnect.
        if let Some(feed) = &self.feed {
            let current = feed.borrow().as_ref().map(|s| s.connection);
            if self.connection.is_some() && self.connection != current {
                self.disconnected = true;
            }
            self.connection = current;
        }
        let stale = self.stale.take();
        if std::mem::take(&mut self.disconnected) {
            Some(("行情订阅断开，等待完整采样", cursor * 1000))
        } else {
            stale.map(|ms| ("盘中行情已过时，等待新成交", ms))
        }
    }
    // A frame received while waiting for an exchange acknowledgement
    // cannot be a post-fill signal.
    pub fn discard_pending(&mut self) {
        self.armed_ms = Utc::now().timestamp_millis();
        self.last = self.armed_ms;
    }
    /// With no intrabar stream there is no pending price observation before
    /// the next close. The wall clock may advance cash, never market time.
    pub fn cash_horizon(&self, cursor: i64) -> Option<i64> {
        self.feed.is_none().then(|| {
            Utc::now()
                .timestamp()
                .min(cursor + i64::from(self.step) - 1)
        })
    }
    pub async fn next(&mut self, cursor: i64) -> Result<Event> {
        let end_ms = (cursor + i64::from(self.step)) * 1000;
        let now = Utc::now().timestamp_millis();
        if now >= end_ms + CLOSE_LAG_MS {
            return Ok(Event::Close);
        }
        let limit = Instant::now()
            + Duration::from_millis((end_ms + CLOSE_LAG_MS - now).clamp(1, 600) as u64);
        if let Some(feed) = &mut self.feed {
            if self.next > Instant::now() {
                time::sleep_until(self.next.min(limit)).await;
            }
            if Instant::now() < limit
                && let Ok(result) = time::timeout_at(limit, feed.changed()).await
            {
                if result.is_err() {
                    self.disconnected = true;
                    self.feed = Some(subscribe(
                        self.instrument.as_ref().context("订阅未绑定合约")?,
                        self.step,
                    )?);
                    self.discard_pending();
                    return Ok(Event::Check);
                }
                let snapshot = feed.borrow_and_update().clone();
                if let Some(t) = snapshot.as_ref() {
                    self.disconnected |= self
                        .connection
                        .replace(t.connection)
                        .is_some_and(|old| old != t.connection);
                } else {
                    self.connection = None;
                    self.disconnected = true;
                }
                if let Some(t) = snapshot
                    && t.received_ms > self.armed_ms
                {
                    let now = Utc::now().timestamp_millis();
                    if t.ms > self.last
                        && t.ms >= cursor * 1000
                        && t.ms < end_ms
                        && now - t.ms > MAX_AGE_MS
                    {
                        self.stale = Some(t.ms);
                    } else if let Some(bar) = t.eligible(self.step, cursor, self.last, now) {
                        self.next = Instant::now() + self.spacing;
                        self.last = t.ms;
                        return Ok(Event::Price(bar, t.ms));
                    }
                }
                // A missing prefix must not create an unbounded wake-up loop.
                self.next = Instant::now() + self.spacing;
            }
        } else {
            time::sleep_until(limit).await;
        }
        Ok(if Utc::now().timestamp_millis() >= end_ms + CLOSE_LAG_MS {
            Event::Close
        } else {
            Event::Check
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: i64 = 1_800_000_000;
    #[test]
    fn independent_workers_keep_their_own_trade_and_chart_streams() -> Result<()> {
        // Entering a current-thread runtime without polling it spawns no network I/O.
        let a = tokio::runtime::Builder::new_current_thread().build()?;
        let b = tokio::runtime::Builder::new_current_thread().build()?;
        let inst = Instrument {
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
            contract_size: 1.,
            tick_size: 0.01,
            lot_size: 0.001,
        };
        let (first, chart_a) = {
            let _guard = a.enter();
            let rx = channel(&inst, 60, true)?.0;
            assert!(rx.same_channel(&channel(&inst, 300, true)?.0));
            (rx, super::super::live::subscribe(inst.clone(), 60, false)?)
        };
        let (second, chart_b) = {
            let _guard = b.enter();
            (
                channel(&inst, 300, true)?.0,
                super::super::live::subscribe(inst, 60, false)?,
            )
        };
        assert!(!first.same_channel(&second));
        assert!(!chart_a.same_channel(&chart_b));
        drop(a);
        assert!(second.has_changed().is_ok() && chart_b.has_changed().is_ok());
        drop(b);
        assert!(second.has_changed().is_err() && chart_b.has_changed().is_err());
        Ok(())
    }
    fn print(id: u64, offset: i64, price: f64) -> Print {
        Print {
            id,
            ms: START * 1000 + offset,
            price,
            volume: 1.,
        }
    }
    #[test]
    fn same_second_trades_are_folded_once_and_never_backfill_a_disconnect() -> Result<()> {
        let now = START * 1000 + 380;
        let mut a = Accumulator::new(START * 1000 - 1000);
        for p in [
            print(1, 10, 100.),
            print(2, 80, 105.),
            print(2, 80, 105.),
            print(3, 260, 95.),
            print(4, 330, 102.),
        ] {
            a.push(p, now)?;
        }
        let bar = a.latest.eligible(60, START, 0, now).unwrap();
        assert_eq!(
            (bar.open, bar.high, bar.low, bar.close, bar.volume),
            (100., 105., 95., 102., 4.)
        );
        assert!(a.latest.eligible(60, START, 0, now + 2100).is_none());
        assert!(a.latest.eligible(60, START, a.latest.ms, now).is_none());
        assert!(a.latest.eligible(60, START - 60, 0, now).is_none());
        assert!(a.push(print(5, 240, 93.), now).is_err());
        let mut reconnect = Accumulator::new(START * 1000 + 310);
        reconnect.push(print(8, 350, 103.), now)?;
        assert!(reconnect.latest.eligible(60, START, 0, now).is_none());
        reconnect.push(print(9, 60020, 105.), now + 60000)?;
        assert!(
            reconnect
                .latest
                .eligible(60, START + 60, 0, now + 60000)
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn leading_prints_wait_for_wall_clock_without_losing_a_quiet_market() -> Result<()> {
        let now = START * 1000;
        let mut a = Accumulator::new(now);
        let (tx, rx) = watch::channel(None);
        let mut queue = Pending::default();
        for (id, lead) in [(1, 220), (2, 320), (3, 320), (4, 410)] {
            a.push(print(id, lead, 100. + id as f64), now)?;
            queue.push(a.latest.clone());
            assert!(queue.publish_due(now, &tx).is_some());
            assert!(rx.borrow().is_none());
        }
        assert_eq!(queue.0.len(), 3);
        assert!(queue.publish_due(now + 319, &tx).is_some());
        let earliest = rx.borrow().clone().unwrap();
        assert_eq!(earliest.ms, now + 220);
        assert_eq!(earliest.bar(60).unwrap().volume, 1.);
        assert!(queue.publish_due(now + 320, &tx).is_some());
        let mid = rx.borrow().clone().unwrap();
        assert_eq!(mid.bar(60).unwrap().close, 103.);
        assert_eq!(mid.bar(60).unwrap().volume, 3.);
        assert!(queue.publish_due(now + 415, &tx).is_none());
        let final_tick = rx.borrow().clone().unwrap();
        assert_eq!(
            final_tick
                .eligible(60, START, mid.ms, now + 415)
                .unwrap()
                .close,
            104.
        );
        assert!(final_tick.eligible(60, START, mid.ms, now + 409).is_none());
        assert!(a.push(print(5, 2001, 105.), now).is_err());
        Ok(())
    }

    #[test]
    fn verified_prefix_only_seeds_bars_and_cannot_complete_a_longer_window() -> Result<()> {
        let now = START * 1000 + 60_000;
        let mut stream =
            Accumulator::with_prefix(now, vec![print(1, 60000, 98.), print(2, 60100, 108.)]);
        assert_eq!(stream.latest.received_ms, 0);
        assert!(!stream.push(print(2, 60100, 108.), now + 23000)?);
        assert!(stream.push(print(3, 83000, 92.), now + 23000)?);
        let bar = stream
            .latest
            .eligible(60, START + 60, 0, now + 23000)
            .unwrap();
        assert_eq!(
            (bar.open, bar.high, bar.low, bar.close, bar.volume),
            (98., 108., 92., 92., 3.)
        );
        assert!(stream.latest.eligible(300, START, 0, now + 23000).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn ordinary_clock_detects_a_coalesced_disconnect_with_identical_prefix() -> Result<()> {
        let now = Utc::now().timestamp_millis();
        let start = now / 1000 - 2;
        let (tx, rx) = watch::channel(None);
        let mut c = Clock {
            instrument: None,
            disconnected: false,
            stale: None,
            connection: None,
            feed: Some(rx),
            next: Instant::now(),
            spacing: Duration::ZERO,
            last: 0,
            armed_ms: 0,
            step: 60,
        };
        let mut a = Accumulator::new(start * 1000);
        a.push(
            Print {
                id: 1,
                ms: now - 150,
                price: 10.,
                volume: 1.,
            },
            now,
        )?;
        tx.send_replace(Some(Arc::new(a.latest)));
        assert!(matches!(c.next(start).await?, Event::Price(..)));
        assert!(c.take_interruption(start).is_none());
        tx.send_replace(None);
        let mut b = Accumulator::new(start * 1000);
        b.push(
            Print {
                id: 2,
                ms: now - 100,
                price: 10.,
                volume: 1.,
            },
            now,
        )?;
        tx.send_replace(Some(Arc::new(b.latest.clone())));
        assert!(matches!(c.next(start).await?, Event::Price(..)));
        assert!(c.take_interruption(start).is_some());
        b.push(
            Print {
                id: 3,
                ms: now,
                price: 11.,
                volume: 1.,
            },
            now,
        )?;
        tx.send_replace(Some(Arc::new(b.latest)));
        assert!(matches!(c.next(start).await?, Event::Price(..)));
        assert!(c.take_interruption(start).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn stale_frame_on_still_open_subscription_invalidates_pending_confirmations() -> Result<()>
    {
        let now = Utc::now().timestamp_millis();
        let cursor = now / 1000 - 10;
        let (tx, rx) = watch::channel(None);
        let mut c = Clock {
            instrument: None,
            disconnected: false,
            stale: None,
            connection: None,
            feed: Some(rx),
            next: Instant::now(),
            spacing: Duration::ZERO,
            last: 0,
            armed_ms: 0,
            step: 60,
        };
        let mut a = Accumulator::new(cursor * 1000);
        let time = now - 4500;
        a.push(
            Print {
                id: 1,
                ms: time,
                price: 10.,
                volume: 1.,
            },
            now,
        )?;
        tx.send_replace(Some(Arc::new(a.latest.clone())));
        assert!(matches!(c.next(cursor).await?, Event::Check));
        assert_eq!(c.take_interruption(cursor).map(|v| v.1), Some(time));
        assert!(c.take_interruption(cursor).is_none());
        a.push(
            Print {
                id: 2,
                ms: now,
                price: 11.,
                volume: 1.,
            },
            now,
        )?;
        tx.send_replace(Some(Arc::new(a.latest)));
        assert!(matches!(c.next(cursor).await?,Event::Price(_,t) if t==now));
        Ok(())
    }

    #[tokio::test]
    async fn pending_print_received_before_ack_is_not_a_post_fill_signal() -> Result<()> {
        let now = Utc::now().timestamp_millis();
        let cursor = now / 1000 - 1;
        let (tx, rx) = watch::channel(None);
        let mut clock = Clock {
            instrument: None,
            disconnected: false,
            stale: None,
            connection: None,
            feed: Some(rx),
            next: Instant::now(),
            spacing: Duration::from_millis(20),
            last: 0,
            armed_ms: 0,
            step: 60,
        };
        let mut prices = Accumulator::new(cursor * 1000 + 1);
        let trade = Print {
            id: 1,
            ms: now,
            price: 105.,
            volume: 1.,
        };
        prices.push(trade, now - 300)?;
        tx.send_replace(Some(Arc::new(prices.latest.clone())));
        assert_eq!(clock.notice(cursor), Some("aligning"));
        prices.latest.since = cursor * 1000;
        tx.send_replace(Some(Arc::new(prices.latest.clone())));
        clock.discard_pending();
        // Reproduce a price received 300 ms ahead, with settlement in between.
        clock.armed_ms = now - 100;
        clock.last = clock.armed_ms;
        assert!(matches!(clock.next(cursor).await?, Event::Check));
        assert_eq!(clock.notice(cursor), Some("idle"));
        Ok(())
    }

    #[tokio::test]
    async fn cadence_never_reuses_a_trade_and_close_path_is_independent() -> Result<()> {
        let mut job: crate::config::Job =
            crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        let mut run = Research {
            market_sources: None,
            data_sources: None,
            aggregate_exchanges: Default::default(),
            signal_version: None,
            signal_source: Default::default(),
            playback: None,
            runtime: None,
            evaluation_ms: None,
            exchange: "gate".into(),
            profile: serde_json::Value::Null,
            revision: None,
            symbol: "ETH_USDT".into(),
            start: String::new(),
            end: String::new(),
            research_settings: Default::default(),
            sample_seconds: 60,
            source: "public".into(),
            rolling_snapshot: false,
            from: 0,
            until: 0,
        };
        assert_eq!(cadence(&run, &job.strategy), None);
        job.strategy.timing = crate::strategy::Timing::Intrabar;
        assert_eq!(cadence(&run, &job.strategy), Some(200));
        run.evaluation_ms = Some(20);
        assert_eq!(cadence(&run, &job.strategy), Some(20));
        run.source = "sample".into();
        assert_eq!(cadence(&run, &job.strategy), None);
        for delay in [20, 200] {
            let now = Utc::now().timestamp_millis();
            let cursor = now / 1000 - 1;
            let mut prices = Accumulator::new(cursor * 1000);
            let (tx, rx) = watch::channel(None);
            let mut clock = Clock {
                instrument: None,
                disconnected: false,
                stale: None,
                connection: None,
                feed: Some(rx),
                next: Instant::now(),
                spacing: Duration::from_millis(delay),
                last: 0,
                armed_ms: 0,
                step: 60,
            };
            assert_eq!(clock.notice(cursor), Some("connecting"));
            for i in [1, 2, 3] {
                prices.push(
                    Print {
                        id: i as u64,
                        ms: now - 40 + i,
                        price: 100. + i as f64,
                        volume: 1.,
                    },
                    now,
                )?;
                tx.send_replace(Some(Arc::new(prices.latest.clone())));
                if i == 1 {
                    assert!(matches!(clock.next(cursor).await?,Event::Price(_,t) if t==now-39));
                }
            }
            let before = clock.next;
            assert!(
                matches!(clock.next(cursor).await?,Event::Price(b,t) if b.close==103. && t==now-37)
            );
            assert!(Instant::now() >= before);
            assert_eq!(clock.notice(cursor), Some("streaming"));
            // A stale snapshot must not evaluate again, even if re-published.
            tx.send_replace(Some(Arc::new(prices.latest.clone())));
            assert!(matches!(clock.next(cursor).await?, Event::Check));
            assert!(matches!(clock.next(cursor - 60).await?, Event::Close));
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "read-only public exchange WebSockets"]
    async fn public_streams() -> Result<()> {
        let mut probes = tokio::task::JoinSet::new();
        for venue in ["gate", "okx", "bitget", "binance"] {
            probes.spawn(async move {
                let mut inst = super::super::tape::Source::Sample
                    .instrument("gate", "ETH_USDT")
                    .await?;
                inst.exchange = venue.to_owned();
                let feed = Feed::new(&inst, 60)?;
                let (tx, mut rx) = watch::channel(None);
                let raw = broadcast::channel(8).0;
                let result = tokio::select! {
                    r=socket(&feed,&tx,&raw,venue=="gate",60,None)=>r,
                    r=rx.changed()=>r.map_err(anyhow::Error::from),
                    _=time::sleep(Duration::from_secs(20))=>Err(anyhow::anyhow!("timeout"))
                };
                println!(
                    "public {venue} {:?}",
                    result.as_ref().map(|_| rx.borrow().as_ref().map(|s| s.ms))
                );
                result?;
                ensure!(rx.borrow().is_some(), "no frame");
                Ok::<_, anyhow::Error>(())
            });
        }
        let mut success = 0;
        while let Some(p) = probes.join_next().await {
            if p?.is_ok() {
                success += 1;
            }
        }
        ensure!(success == 4, "{success}/4 public feeds reachable");
        Ok(())
    }
}
