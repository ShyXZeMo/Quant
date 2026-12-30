//! Loss-sensitive subscribers use a bounded ordered stream, not the chart's
//! latest-value channel. A short disconnect can be repaired only with a
//! verified overlap of the same public contract. No cross-venue substitution.
use super::{Instrument, MarkEvent, Print, Receiver, TradeUpdate, channel};
use crate::exchange::public::{Feed, precision::Mark};
use crate::workbench::quotes;
use anyhow::{Context, Result, ensure};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout},
};

type Trades = broadcast::Receiver<Option<TradeUpdate>>;

pub(in crate::workbench) struct Raw {
    _keep: Receiver,
    stream: Trades,
    contract: Instrument,
    ready: VecDeque<Print>,
    last: Option<Print>,
    // The latest explicit internal record cannot also be a market trade.
    internal: Option<(u64, i64)>,
    checked: Instant,
    // Only a transport event triggers a mandatory overlap. Public trade
    // IDs order the records but need not be consecutive on any venue.
    interrupted: Option<&'static str>,
    // A failed REST call must not consume the right-hand WebSocket proof.
    required: Option<Print>,
    // The REST round trip may complete within a single poll. The caller
    // must still fence older entries before processing the returned rows.
    repaired: Option<(i64, usize)>,
    marks: broadcast::Receiver<MarkEvent>,
    head: Option<MarkEvent>,
    mark_loss: bool,
    confirmed_ms: Option<i64>,
    latest_mark: Option<Mark>,
    sealed_before: i64,
}

pub(in crate::workbench) fn raw(inst: &Instrument, step: u32) -> Result<Raw> {
    let (_keep, tx) = channel(inst, step, true)?;
    Ok(Raw {
        _keep,
        stream: tx.prints.subscribe(),
        contract: inst.clone(),
        ready: VecDeque::new(),
        last: None,
        internal: None,
        checked: Instant::now(),
        interrupted: None,
        required: None,
        repaired: None,
        marks: tx.marks.subscribe(),
        head: None,
        mark_loss: false,
        confirmed_ms: None,
        latest_mark: None,
        sealed_before: 0,
    })
}

impl Raw {
    fn rejoin(&mut self) -> Result<()> {
        // Channel keys are per instrument and precision. The step parameter
        // is used by non-precision bootstrap only. Keep both overlap anchors.
        let (keep, tx) = channel(&self.contract, 60, true)?;
        self._keep = keep;
        self.stream = tx.prints.subscribe();
        self.marks = tx.marks.subscribe();
        self.confirmed_ms = None;
        self.mark_loss = true;
        self.interrupted = self.last.map(|_| "重新订阅");
        eprintln!(
            "market_rejoin venue={} symbol={} last_id={:?}",
            self.contract.exchange,
            self.contract.symbol,
            self.last.map(|p| p.id)
        );
        Ok(())
    }
    #[cfg(test)]
    pub fn disconnect_subscriber(&mut self) -> Result<()> {
        self.rejoin()
    }
    pub fn take_repair(&mut self) -> Option<(i64, usize)> {
        self.repaired.take()
    }
    pub fn take_mark_loss(&mut self) -> bool {
        std::mem::take(&mut self.mark_loss)
    }
    pub fn mark_price(&self) -> Option<f64> {
        self.latest_mark.map(|m| m.price)
    }
    /// Merge by exchange time. Never feed the learner a mark that became
    /// visible after the print/close it is currently evaluating.
    pub fn marks_through(&mut self, through: i64) -> Result<Vec<Mark>> {
        let mut out = Vec::new();
        loop {
            let event = if let Some(v) = self.head.take() {
                v
            } else {
                match self.marks.try_recv() {
                    Ok(v) => v,
                    Err(broadcast::error::TryRecvError::Empty) => break,
                    Err(broadcast::error::TryRecvError::Lagged(lost)) => {
                        eprintln!(
                            "market_marks venue={} symbol={} dropped={lost} through_ms={through}",
                            self.contract.exchange, self.contract.symbol
                        );
                        self.confirmed_ms = None;
                        self.mark_loss = true;
                        continue;
                    }
                    Err(broadcast::error::TryRecvError::Closed) => {
                        self.rejoin()?;
                        break;
                    }
                }
            };
            // Prints and marks are separate streams. A late update for an
            // already committed interval must neither rewrite its close nor
            // trigger a stop, timeout or signal in the following one.
            let (MarkEvent::Quote(row) | MarkEvent::Confirmation(row)) = event;
            if row.ms < self.sealed_before {
                continue;
            }
            if row.ms > through {
                self.head = Some(event);
                break;
            }
            if matches!(event, MarkEvent::Confirmation(_)) {
                // A subscriber can join mid-stream or discard a late ticker
                // from a sealed interval. Recheck against its own quote.
                if self
                    .latest_mark
                    .is_some_and(|q| q.price == row.price && q.ms < row.ms)
                    && self.confirmed_ms.is_none_or(|ms| ms < row.ms)
                {
                    self.confirmed_ms = Some(row.ms);
                }
                continue;
            }
            ensure!(
                self.latest_mark.is_none_or(|old| row.ms >= old.ms),
                "实时标记价时钟倒退"
            );
            self.confirmed_ms = None;
            self.latest_mark = Some(row);
            out.push(row);
        }
        Ok(out)
    }
    /// Seal [start, end) only after the close (or activation seed) was
    /// validated. A quote exactly at end belongs to the next interval.
    pub(super) fn seal_marks(&mut self, end: i64) -> Result<Mark> {
        ensure!(end > self.sealed_before, "标记价格收盘边界未推进");
        let mark = self.check_mark(end)?;
        self.sealed_before = end;
        Ok(mark)
    }

    fn check_mark(&self, end: i64) -> Result<Mark> {
        let mark = self.latest_mark.context("标记价格订阅尚无有效报价")?;
        let observed = self.confirmed_ms.unwrap_or(mark.ms);
        ensure!(
            (1..=15000).contains(&(end - observed)),
            "标记价格订阅缺少最近更新，收盘时间 {end}，最近一次核实时间 {observed}"
        );
        Ok(mark)
    }

    pub fn last_ms(&self) -> Option<i64> {
        self.last.map(|p| p.ms)
    }
    /// A verified page is still historical until its right edge has been
    /// reached. An early row within the TTL is not permission to re-arm.
    pub fn caught_up(&self) -> bool {
        self.interrupted.is_none() && self.required.is_none() && self.ready.is_empty()
    }
    pub fn interrupted(&self) -> Option<&'static str> {
        self.interrupted
    }
    pub fn market(&self) -> &Instrument {
        &self.contract
    }
    pub fn mark_ready(&self, end: i64) -> bool {
        self.check_mark(end).is_ok()
    }
    // A small number of venues have no sub-minute mark archive. Preserve
    // the old valuation only, never its freshness. No new mark event.
    pub(super) fn hold_mark(&mut self, end: i64) -> Result<Mark> {
        let q = self.latest_mark.context("没有可保留的已核实标记价格")?;
        ensure!(end > self.sealed_before && q.ms < end, "估值标记价时钟无效");
        self.sealed_before = end;
        Ok(q)
    }
    pub fn install_close(&mut self, end: i64, price: f64) -> Result<()> {
        ensure!(
            end > self.sealed_before
                && price.is_finite()
                && price > 0.
                && self.latest_mark.is_none_or(|v| v.ms < end),
            "补读标记价格或时间无效"
        );
        self.latest_mark = Some(Mark { ms: end - 1, price });
        self.confirmed_ms = None;
        Ok(())
    }
    pub fn awaiting_link(&self) -> bool {
        // After a control event or internal ID the next market print may
        // already be queued. Do not let the wall clock overtake that print.
        self.ready.is_empty() && (self.interrupted.is_some() || !self.stream.is_empty())
    }

    pub async fn recv(&mut self) -> Result<Print> {
        loop {
            if let Some(p) = self.poll(Duration::from_secs(1)).await? {
                return Ok(p);
            }
        }
    }
    pub async fn poll(&mut self, wait: Duration) -> Result<Option<Print>> {
        if let (Some(a), Some(p), Some(reason)) = (self.last, self.required, self.interrupted) {
            self.repair(a, p, reason).await?;
            self.interrupted = None;
            self.required = None;
        }
        if self.ready.is_empty() {
            // A quiet market is not a disconnect. If the socket resumes
            // during a precautionary REST probe, process the stream event
            // immediately, retaining checks after a transport interruption.
            let message = match timeout(wait, self.stream.recv()).await {
                Ok(msg) => msg,
                Err(_)
                    if self.checked.elapsed() >= Duration::from_secs(2)
                        && self.last.is_some()
                        && self.interrupted.is_none()
                        && self.internal.is_none() =>
                {
                    let anchor = self.last.unwrap();
                    let feed = Feed::new(&self.contract, 60)?;
                    self.checked = Instant::now();
                    tokio::select! {
                        biased;
                        msg=self.stream.recv()=>msg,
                        probe=Self::probe(&feed, anchor)=>{
                            self.checked = Instant::now();
                            // A failed optional read (including a shared host
                            // cooldown) cannot establish a disconnect. Mandatory
                            // recovery still requires a confirmed overlap.
                            if let Ok(rows) = probe {
                                self.ready.extend(rows);
                            }
                            // Expose the first print before any mark or timer
                            // can run ahead of an already verified batch.
                            return self.dequeue();
                        }
                    }
                }
                Err(_) => return Ok(None),
            };
            match message {
                Ok(Some(TradeUpdate::Internal { id, ms })) => {
                    ensure!(self.contract.exchange == "gate", "交易所不支持内部成交编号");
                    if let Some(a) = self.last {
                        ensure!(id != a.id, "同一成交编号的类型发生变化");
                        let (prev, at) = self.internal.unwrap_or((a.id, a.ms));
                        if id > prev {
                            ensure!(ms >= at, "内部成交时间倒退");
                            self.internal = Some((id, ms));
                        }
                    }
                    return Ok(None);
                }
                Ok(Some(TradeUpdate::Market(p))) => {
                    if let Some(a) = self.last {
                        if p.id <= a.id {
                            if p.id == a.id {
                                ensure!(p == a, "同一成交编号的数据发生变化");
                                self.interrupted = None;
                            }
                            return Ok(None);
                        }
                        ensure!(p.ms >= a.ms, "逐笔成交时间倒退");
                        if let Some((id, ms)) = self.internal {
                            ensure!(
                                p.id > id && p.ms >= ms,
                                "内部成交与公开成交的编号或时间冲突"
                            );
                        }
                        if let Some(reason) = self.interrupted {
                            self.required = Some(p);
                            self.repair(a, p, reason).await?;
                            self.required = None;
                        } else {
                            self.ready.push_back(p);
                        }
                    } else {
                        self.ready.push_back(p);
                    }
                    self.interrupted = None;
                }
                // Wait for the next real market print before checking the overlap.
                Ok(None) => self.interrupted = self.last.map(|_| "行情重连"),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    self.interrupted = self.last.map(|_| "订阅积压")
                }
                Err(broadcast::error::RecvError::Closed) => self.rejoin()?,
            }
        }
        self.dequeue()
    }

    fn dequeue(&mut self) -> Result<Option<Print>> {
        if let Some(p) = self.ready.pop_front() {
            ensure!(self.last.is_none_or(|a| p.ms >= a.ms), "逐笔补读时间倒退");
            self.internal = None;
            self.last = Some(p);
            self.checked = Instant::now();
            Ok(Some(p))
        } else {
            Ok(None)
        }
    }

    // A quiet-market probe is best effort and preempted by the socket.
    // Never block the next print on a long archive download or a stale page.
    async fn probe(feed: &Feed, anchor: Print) -> Result<Vec<Print>> {
        let url = feed.recovery_url(anchor, None, false)?;
        let data = timeout(Duration::from_millis(1500), quotes::live_tail(url))
            .await
            .context("逐笔探测超时")??;
        feed.recover(&data, anchor, None)
    }

    async fn repair(&mut self, anchor: Print, required: Print, reason: &str) -> Result<()> {
        let feed = Feed::new(&self.contract, 60)?;
        let started = Instant::now();
        let venue = &self.contract.exchange;
        let symbol = &self.contract.symbol;
        eprintln!(
            "market_gap venue={venue} symbol={symbol} reason={reason} from_ms={} until_ms={} from_id={} until_id={}",
            anchor.ms, required.ms, anchor.id, required.id
        );
        let rows = recover_overlap(&feed, anchor, required, quotes::live_tail)
            .await
            .with_context(|| {
                format!(
                    "{} {} {reason}后逐笔重叠记录无法核实，停止推进（成交编号 {} → {}）",
                    self.contract.exchange, self.contract.symbol, anchor.id, required.id
                )
            })?;
        if let Some((id, ms)) = self.internal {
            ensure!(
                rows.iter()
                    .all(|p| (p.id < id && p.ms <= ms) || (p.id > id && p.ms >= ms)),
                "补读与内部成交编号冲突"
            );
        }
        eprintln!(
            "market_repair venue={venue} symbol={symbol} from_id={} until_id={} prints={} elapsed_ms={}",
            anchor.id,
            required.id,
            rows.len(),
            started.elapsed().as_millis()
        );
        self.repaired = Some((anchor.ms, rows.len()));
        self.ready.extend(rows);
        self.checked = Instant::now();
        Ok(())
    }
}

// A transport interruption requires a same-contract overlap. Return only
// published prints up to the right edge, never an inferred fill.
async fn recover_overlap<F: Future<Output = Result<Vec<u8>>>>(
    feed: &Feed,
    anchor: Print,
    required: Print,
    mut request: impl FnMut(String) -> F,
) -> Result<Vec<Print>> {
    let mut wide = false;
    let mut offset = 0_u64;
    let mut last = None;
    let started = Instant::now();
    for (delay, budget, publish_ms) in [(0, 1500, 0), (180, 2400, 650), (420, 4200, 3000)] {
        if delay > 0 {
            // REST may still be publishing the latest WebSocket print. Do not
            // spend every attempt on the same stale page. These offsets are
            // measured from the first request, inside the retry time budget.
            let pause = Duration::from_millis(delay);
            let publish = Duration::from_millis(publish_ms).saturating_sub(started.elapsed());
            sleep(if wide { pause.max(publish) } else { pause }).await;
        }
        let mut url = feed.recovery_url(anchor, Some(required), wide)?;
        if offset != 0 {
            url.push_str(&format!("&offset={offset}"));
        }
        match timeout(Duration::from_millis(budget), request(url)).await {
            Ok(Ok(bytes)) => match feed.recover(&bytes, anchor, Some(required)) {
                Ok(rows) => return Ok(rows),
                Err(e) if e.is::<crate::exchange::public::precision::MissingPrint>() => {
                    if wide && publish_ms == 3000 {
                        let page: serde_json::Value = serde_json::from_slice(&bytes)?;
                        if page
                            .as_array()
                            .or_else(|| page["data"].as_array())
                            .is_some_and(|rows| rows.len() >= 100)
                        {
                            return feed.recover_pages(anchor, required, &mut request).await;
                        }
                    }
                    offset = feed
                        .older_gate_page(&bytes, anchor, required)?
                        .map_or(0, |by| (offset + by).min(7000));
                    wide = true;
                    last = Some(e);
                }
                Err(e) => return Err(e),
            },
            Ok(Err(e)) if quotes::temporary(&e) => last = Some(e),
            Ok(Err(e)) => return Err(e),
            Err(e) => {
                last = Some(
                    anyhow::Error::new(e)
                        .context(format!("逐笔补读超时（单次等待 {budget} 毫秒）")),
                )
            }
        }
    }
    Err(last.unwrap()).context("已补读 3 次")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn instrument() -> Instrument {
        Instrument {
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
            tick_size: 0.01,
            lot_size: 0.1,
            contract_size: 0.01,
        }
    }

    fn reader(
        stream: broadcast::Receiver<Option<TradeUpdate>>,
        marks: broadcast::Receiver<MarkEvent>,
    ) -> Raw {
        Raw {
            _keep: tokio::sync::watch::channel(None).1,
            stream,
            contract: instrument(),
            ready: VecDeque::new(),
            last: None,
            internal: None,
            checked: Instant::now(),
            interrupted: None,
            required: None,
            repaired: None,
            marks,
            head: None,
            mark_loss: false,
            confirmed_ms: None,
            latest_mark: None,
            sealed_before: 0,
        }
    }

    fn print(id: u64, ms: i64) -> Print {
        Print {
            id,
            price: 100.,
            volume: 0.001,
            ms,
        }
    }

    #[tokio::test]
    async fn repaired_prints_inside_ttl_stay_blocked_through_the_right_edge() -> Result<()> {
        use crate::workbench::{
            layered::markets::Markets,
            recovery::{self, Recovery},
            ticks::Stream,
        };
        let (tx, ticks) = broadcast::channel(8);
        let (_marks, rx) = broadcast::channel(8);
        let at = recovery::now() - 100;
        tx.send(Some(TradeUpdate::Market(print(10, at - 500))))?;
        let mut stream = Stream::from_raw(reader(ticks, rx)).await?;
        stream.raw.latest_mark = Some(Mark {
            ms: at - 300,
            price: 100.,
        });
        stream.next = None;
        stream
            .raw
            .ready
            .extend([print(11, at), print(12, at + 10), print(13, at + 20)]);
        stream.raw.repaired = Some((at - 500, 3));
        let mut markets = Markets {
            execution: stream,
            signal: None,
        };
        let mut rec = Recovery::default();
        for i in 0..3 {
            markets.poll(&mut rec, None, at / 1000 + 10).await?;
            let ms = markets.execution.next.unwrap().ms;
            markets.observed(&mut rec, None, ms).await?;
            assert_eq!(rec.active(), i < 2);
            assert!(rec.blocked(ms, recovery::ENTRY_MS));
            markets.execution.next = None;
        }
        assert!(rec.fence().is_some_and(|t| t >= at + 20));
        Ok(())
    }

    #[tokio::test]
    async fn delayed_10s_stream_keeps_empty_windows_then_waits_for_a_fresh_signal() -> Result<()> {
        use crate::workbench::{
            layered::markets::Markets,
            recovery::{self, Recovery},
            ticks::Stream,
        };
        let (tx, ticks) = broadcast::channel(32);
        let (marks, rx) = broadcast::channel(32);
        let mut rec = Recovery::default();
        let now = recovery::now();
        let start = now / 10000 * 10 - 30;
        let first = print(2, start * 1000 + 1);
        for p in [print(1, start * 1000 - 1), first] {
            tx.send(Some(TradeUpdate::Market(p)))?;
        }
        for n in 0..4 {
            marks.send(MarkEvent::Quote(Mark {
                ms: (start + n * 10) * 1000 - 1,
                price: 101. + n as f64,
            }))?;
        }
        let mut stream = Stream::from_raw(reader(ticks, rx)).await?;
        stream.align(start).await?;
        let mut markets = Markets {
            execution: stream,
            signal: None,
        };
        markets.poll(&mut rec, None, start + 10).await?;
        assert!(rec.active() && rec.blocked(first.ms, 5000));
        let s = &mut markets.execution;
        assert_eq!(s.next.take(), Some(first));
        s.push(first, start + 10)?;
        tx.send(None)?;
        // Reconnection supplies the exact anchor, no synthetic fills.
        tx.send(Some(TradeUpdate::Market(first)))?;
        let next = print(900, now);
        tx.send(Some(TradeUpdate::Market(next)))?;
        markets.poll(&mut rec, None, start + 10).await?;
        assert!(markets.awaiting_link());
        while markets.next().is_none() {
            markets.poll(&mut rec, None, start + 10).await?;
        }
        assert_eq!(markets.next(), Some((next, false)));
        for n in 1..=3 {
            let end = start + 10 * n;
            markets.execution.raw.marks_through(end * 1000 - 1)?;
            let (ex, obs, held) = markets.close_windows(&mut rec, None, end, 10).await?;
            assert!(!held && ex.bar.ts == end && obs.bar.ts == end);
            assert_eq!(ex.bar.mark, Some(101. + n as f64));
            assert_eq!(ex.bar.volume, if n == 1 { first.volume } else { 0. });
            assert!(rec.blocked(end * 1000, 5000));
            if n < 3 {
                markets.caught_up(&mut rec, None, end, 10).await?;
                assert!(rec.active());
            }
        }
        markets.observed(&mut rec, None, now).await?;
        assert!(!rec.active() && rec.blocked(now, 5000));
        assert!(!rec.blocked(rec.fence().unwrap() + 1, 5000));
        assert_eq!(markets.execution.next, Some(next));
        Ok(())
    }
    #[tokio::test]
    async fn gate_internal_ids_never_become_market_prints() -> Result<()> {
        let (tx, ticks) = broadcast::channel(16);
        let (_marks, rx) = broadcast::channel(1);
        let mut raw = reader(ticks, rx);
        let feed = Feed::new(&instrument(), 60)?;
        let at = 1_700_000_000_233_i64;
        let frame = json!({"channel":"futures.trades","event":"update","result":[
            {"contract":"ETH_USDT","id":95,"create_time_ms":at+19,"price":"100","size":"0.1"},
            {"contract":"ETH_USDT","id":94,"create_time_ms":at+7,"is_internal":true,"price":"300","size":5000},
            {"contract":"ETH_USDT","id":93,"create_time_ms":at+6,"is_internal":true,"price":"20","size":7000},
            {"contract":"ETH_USDT","id":92,"create_time_ms":at,"price":"100","size":"-0.1"}
        ]});
        let bytes = serde_json::to_vec(&frame)?;
        let updates = feed.trades(&bytes)?;
        let a = print(92, at);
        let b = print(95, at + 19);
        assert_eq!(
            updates
                .iter()
                .filter_map(TradeUpdate::market)
                .collect::<Vec<_>>(),
            [a, b]
        );
        for update in updates {
            tx.send(Some(update))?;
        }
        assert_eq!(raw.recv().await?, a);
        assert!(raw.poll(Duration::ZERO).await?.is_none());
        assert!(raw.interrupted.is_none());
        assert!(raw.poll(Duration::ZERO).await?.is_none());
        assert!(raw.interrupted.is_none());
        assert!(raw.awaiting_link()); // The public print is already queued.
        assert_eq!(raw.last, Some(a));
        assert_eq!(timeout(Duration::from_millis(100), raw.recv()).await??, b);
        assert!(raw.internal.is_none());
        assert!(!raw.awaiting_link());
        assert!(
            feed.trades(frame.to_string().replace("true", "1").as_bytes())
                .is_err()
        );
        assert!(
            feed.trades(frame.to_string().replace("ETH_USDT", "BTC_USDT").as_bytes())
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn forward_ids_on_every_live_venue_need_no_rest_even_across_a_close() -> Result<()> {
        for venue in ["gate", "bitget", "okx", "binance"] {
            let (tx, ticks) = broadcast::channel(16);
            let (_marks, rx) = broadcast::channel(1);
            let mut raw = reader(ticks, rx);
            raw.contract.exchange = venue.into();
            let ms = 1_700_000_009_999;
            let expected = [
                print(10, ms),
                print(12, ms),
                print(19, ms + 1),
                print(98_005, ms + 2),
                print(98_007, ms + 2),
                print(u64::MAX, ms + 3),
            ];
            for p in expected {
                tx.send(Some(TradeUpdate::Market(p)))?;
            }
            for p in expected {
                assert_eq!(
                    timeout(Duration::from_millis(100), raw.recv()).await??,
                    p,
                    "{venue}"
                );
                assert!(raw.ready.is_empty() && raw.interrupted.is_none());
            }
            assert!(!raw.awaiting_link());
            assert!(raw.stream.is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn internal_markers_also_accept_forward_ids_but_reject_conflicting_market_prints()
    -> Result<()> {
        let (tx, ticks) = broadcast::channel(8);
        let (_marks, rx) = broadcast::channel(1);
        let mut raw = reader(ticks, rx);
        let a = print(10, 1_700_000_000_200);
        raw.last = Some(a);
        tx.send(Some(TradeUpdate::Internal {
            id: 18,
            ms: a.ms + 1,
        }))?;
        assert!(raw.poll(Duration::ZERO).await?.is_none());
        assert!(!raw.awaiting_link());
        tx.send(Some(TradeUpdate::Market(print(28, a.ms + 2))))?;
        assert_eq!(
            timeout(Duration::from_millis(100), raw.recv()).await??,
            print(28, a.ms + 2)
        );
        tx.send(Some(TradeUpdate::Internal {
            id: 37,
            ms: a.ms + 3,
        }))?;
        tx.send(Some(TradeUpdate::Market(print(37, a.ms + 3))))?;
        assert!(raw.poll(Duration::ZERO).await?.is_none());
        assert!(raw.poll(Duration::ZERO).await.is_err());
        assert_eq!(raw.last, Some(print(28, a.ms + 2)));
        Ok(())
    }

    #[tokio::test]
    async fn reconnect_replaying_the_same_anchor_resumes_without_an_invented_fill() -> Result<()> {
        let (tx, ticks) = broadcast::channel(8);
        let (_marks, rx) = broadcast::channel(8);
        let mut r = reader(ticks, rx);
        let first = print(10, 1_700_000_000_083);
        let next = print(812, first.ms + 9504);
        tx.send(Some(TradeUpdate::Market(first)))?;
        assert_eq!(r.recv().await?, first);
        tx.send(None)?;
        tx.send(Some(TradeUpdate::Market(first)))?;
        tx.send(Some(TradeUpdate::Market(next)))?;
        assert_eq!(r.poll(Duration::ZERO).await?, None);
        assert!(r.awaiting_link());
        assert_eq!(r.interrupted, Some("行情重连"));
        assert_eq!(r.last, Some(first));
        assert_eq!(timeout(Duration::from_millis(100), r.recv()).await??, next);
        assert!(!r.awaiting_link());
        tx.send(None)?;
        tx.send(Some(TradeUpdate::Market(Print { price: 99., ..next })))?;
        assert!(r.poll(Duration::ZERO).await?.is_none());
        assert!(r.poll(Duration::ZERO).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn lag_is_a_transport_event_and_clock_rollback_still_fails() -> Result<()> {
        let (tx, ticks) = broadcast::channel(1);
        let (_marks, rx) = broadcast::channel(1);
        let mut r = reader(ticks, rx);
        let a = print(1, 1_700_000_000_000);
        r.last = Some(a);
        assert!(r.interrupted.is_none());
        tx.send(Some(TradeUpdate::Market(a)))?;
        tx.send(Some(TradeUpdate::Market(print(9, a.ms))))?;
        assert!(r.poll(Duration::ZERO).await?.is_none());
        assert!(r.awaiting_link());
        assert_eq!(r.interrupted, Some("订阅积压"));
        tx.send(Some(TradeUpdate::Market(print(2, a.ms - 1))))?;
        assert!(r.poll(Duration::ZERO).await?.is_none());
        assert!(r.poll(Duration::ZERO).await.is_err());
        assert_eq!(r.last, Some(a));
        Ok(())
    }

    #[tokio::test]
    async fn reconnect_requires_both_edges_and_only_returns_observed_prints() -> Result<()> {
        let i = instrument();
        let feed = Feed::new(&i, 60)?;
        let start = 1_700_000_000_100;
        let page = |ids: &[u64]| {
            serde_json::to_vec(
                &ids.iter()
                    .map(|id| {
                        json!({
                            "contract":i.symbol, "id":id, "create_time_ms":start + *id as i64,
                            "size":"-0.1","price":"100"
                        })
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let a = print(1, start + 1);
        let b = print(3, start + 3);
        let mut calls = vec![];
        let began = Instant::now();
        let recovered = recover_overlap(&feed, a, b, |url| {
            calls.push(url);
            let data = if calls.len() == 1 {
                page(&[3, 2])
            } else {
                page(&[3, 2, 1])
            };
            std::future::ready(Ok(data))
        })
        .await?;
        assert_eq!(recovered, [print(2, start + 2), b]);
        assert!(began.elapsed() >= Duration::from_millis(650));
        assert!(calls[0].contains("&from=1700000000&to=1700000001&limit=64"));
        assert!(calls[1].ends_with("&limit=1000"));
        // A delayed request is retried at the narrow size. The response
        // can include later trades which must stay on the socket clock.
        let mut attempts = 0;
        let rows = recover_overlap(&feed, a, b, |url| {
            attempts += 1;
            assert!(url.ends_with("&limit=64"));
            let stalled = attempts == 1;
            let data = page(&[4, 3, 2, 1]);
            async move {
                if stalled {
                    std::future::pending::<()>().await;
                }
                Ok(data)
            }
        })
        .await?;
        assert_eq!(attempts, 2);
        assert_eq!(rows, recovered);
        let mut calls = 0;
        let error = recover_overlap(&feed, a, b, |_| {
            calls += 1;
            std::future::ready(Ok(page(&[3, 2])))
        })
        .await
        .unwrap_err();
        assert_eq!(calls, 3);
        assert!(format!("{error:#}").contains("未覆盖最后一次逐笔记录"));
        let mut calls = 0;
        let error = recover_overlap(&feed, a, b, |_| {
            calls += 1;
            std::future::ready(Err(anyhow::anyhow!("不允许请求")))
        })
        .await
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(error.to_string(), "不允许请求");
        Ok(())
    }

    #[tokio::test]
    async fn a_dense_gate_reconnect_seeks_the_earlier_page_and_accepts_sparse_ids() -> Result<()> {
        let f = Feed::new(&instrument(), 60)?;
        let ms = 1_700_000_000_123;
        let (a, b) = (print(400, ms), print(402, ms));
        let mut calls = vec![];
        let recovered = recover_overlap(&f, a, b, |url|{
            let range=|from,to| (from..=to).rev().filter(|&n|n!=401).map(|id|
                json!({"id":id,"contract":"ETH_USDT","price":"100","size":"-0.1","create_time_ms":ms})).collect::<Vec<_>>();
            let data=if url.ends_with("limit=64"){range(1525,1588)}
                else if url.ends_with("offset=1138"){range(1,450)}
                else {vec![]};
            calls.push(url);
            std::future::ready(Ok(serde_json::to_vec(&data).unwrap()))
        }).await?;
        assert_eq!(recovered, [b]);
        assert_eq!(calls.len(), 2);
        assert!(calls[1].ends_with("limit=1000&offset=1138"));
        assert!(calls.iter().all(|u| {
            u.starts_with("https://api.gateio.ws/api/v4/futures/usdt/trades?")
                && u.contains("contract=ETH_USDT")
        }));
        Ok(())
    }

    #[tokio::test]
    async fn alignment_drains_quotes_and_keeps_the_first_future_print() -> Result<()> {
        let (tx, ticks) = broadcast::channel(256);
        let (marks, rx) = broadcast::channel(4);
        let end = 1700000000000;
        let raw = reader(ticks, rx);
        let producer = async {
            for id in 1..=200 {
                let p = Print {
                    id,
                    price: id as f64,
                    volume: 1.,
                    ms: end - (200 - id as i64) * 10,
                };
                marks.send(MarkEvent::Quote(Mark {
                    ms: p.ms,
                    price: p.price + 0.5,
                }))?;
                tx.send(Some(TradeUpdate::Market(p)))?;
                tokio::task::yield_now().await;
            }
            Ok::<_, anyhow::Error>(())
        };
        let consumer = async {
            let mut s = super::super::Stream::from_raw(raw).await?;
            assert_eq!(s.align(end / 1000).await?, (199., 199.5));
            assert_eq!(s.next.unwrap().id, 200);
            assert_eq!(s.raw.marks_through(end)?[0].price, 200.5);
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(producer, consumer)?;
        Ok(())
    }

    #[test]
    fn unchanged_gate_mark_can_validate_a_quiet_close_without_triggering_a_trade() -> Result<()> {
        use MarkEvent::{Confirmation, Quote};
        let end = 1_700_000_000_000;
        let (tx, marks) = broadcast::channel(8);
        let mut raw = reader(broadcast::channel(1).1, marks);
        let ticker = Mark {
            ms: end - 15641,
            price: 100.,
        };
        let update = Mark {
            ms: end - 2100,
            ..ticker
        };
        tx.send(Quote(ticker))?;
        tx.send(Confirmation(update))?;
        assert_eq!(raw.marks_through(update.ms - 1)?, [ticker]);
        assert!(raw.check_mark(end).is_err());
        assert!(raw.marks_through(end - 1)?.is_empty());
        assert_eq!(raw.seal_marks(end)?, ticker);
        assert_eq!(raw.latest_mark, Some(ticker));
        assert_eq!(raw.check_mark(update.ms + 15000)?, ticker);
        assert!(raw.check_mark(update.ms + 15001).is_err());
        Ok(())
    }

    #[test]
    fn corroboration_cannot_seed_reprice_refresh_late_or_cross_a_ticker_change() -> Result<()> {
        use MarkEvent::{Confirmation, Quote};
        let end = 1_700_000_000_000;
        let (tx, marks) = broadcast::channel(16);
        let mut raw = reader(broadcast::channel(1).1, marks);
        let mark = |delta, price| Mark {
            ms: end + delta,
            price,
        };
        tx.send(Confirmation(mark(-12000, 100.)))?;
        assert!(raw.marks_through(end - 12000)?.is_empty());
        assert!(raw.check_mark(end).is_err());
        let ticker = mark(-11000, 100.);
        tx.send(Quote(ticker))?;
        tx.send(Confirmation(mark(-6000, 101.)))?;
        assert_eq!(raw.marks_through(end - 1)?, [ticker]);
        assert_eq!(raw.seal_marks(end)?, ticker);
        tx.send(Confirmation(mark(-1, 100.)))?;
        tx.send(Confirmation(mark(5000, 100.)))?;
        assert!(raw.marks_through(end + 4999)?.is_empty());
        assert!(raw.check_mark(end + 5000).is_err());
        assert!(raw.marks_through(end + 5000)?.is_empty());
        assert_eq!(raw.check_mark(end + 5001)?, ticker);
        // Independent streams can cross. A delayed primary quote is compared
        // against the previous primary, and invalidates the earlier proof.
        let changed = mark(4000, 101.);
        tx.send(Quote(changed))?;
        assert_eq!(raw.marks_through(end + 5001)?, [changed]);
        assert!(raw.check_mark(end + 19001).is_err());
        tx.send(Quote(mark(3999, 101.)))?;
        assert!(raw.marks_through(end + 6000).is_err());
        Ok(())
    }

    #[test]
    fn future_or_stale_marks_cannot_validate_a_close() -> Result<()> {
        let end = 1700000000000;
        let (tx, marks) = broadcast::channel(8);
        let mut raw = reader(broadcast::channel(1).1, marks);
        let quote = |ms| Mark { ms, price: 100. };
        tx.send(MarkEvent::Quote(quote(end - 15001)))?;
        tx.send(MarkEvent::Quote(quote(end)))?;
        assert_eq!(raw.marks_through(end - 1)?, [quote(end - 15001)]);
        assert!(raw.check_mark(end).is_err());
        assert_eq!(raw.marks_through(end)?, [quote(end)]);
        assert!(raw.check_mark(end).is_err());
        raw.check_mark(end + 10000)?;
        tx.send(MarkEvent::Quote(quote(end - 1)))?;
        assert!(raw.marks_through(end + 1).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn empty_native_interval_needs_successor_and_cannot_supply_a_fill() -> Result<()> {
        use crate::domain::Bar;
        let start = 1_700_000_000_000;
        let (tx, ticks) = broadcast::channel(8);
        let (quotes, rx) = broadcast::channel(8);
        for (id, offset) in [(1, -200), (2, 10010)] {
            tx.send(Some(TradeUpdate::Market(Print {
                id,
                ms: start + offset,
                price: 99. + id as f64,
                volume: 1.,
            })))?;
        }
        let mut stream = super::super::Stream::from_raw(reader(ticks, rx)).await?;
        quotes.send(MarkEvent::Quote(Mark {
            ms: start - 20,
            price: 99.,
        }))?;
        stream.align(start / 1000).await?;
        quotes.send(MarkEvent::Quote(Mark {
            ms: start + 9999,
            price: 102.,
        }))?;
        stream.raw.marks_through(start + 9999)?;
        let end = start / 1000 + 10;
        let next = stream.next.take();
        assert!(stream.finish(end, 10).is_err());
        stream.next = next;
        let window = stream.finish(end, 10)?;
        assert_eq!(window.first, end as f64);
        assert_eq!(window.bar.close, 100.);
        assert_eq!(window.bar.liquidity_lots, Some(0));
        assert_eq!(window.bar.mark, Some(102.));
        assert_eq!(stream.next, next);
        window.verify("gate", 0.01, window.bar)?;
        assert!(
            window
                .verify(
                    "gate",
                    0.01,
                    Bar {
                        volume: 0.1,
                        ..window.bar
                    }
                )
                .is_err()
        );
        Ok(())
    }
    #[tokio::test]
    async fn sealed_windows_ignore_late_marks_without_repricing_the_next_window() -> Result<()> {
        let start = 1_700_000_000_000;
        let (tx, ticks) = broadcast::channel(8);
        let (quotes, rx) = broadcast::channel(16);
        let quote = |ms, price| Mark { ms, price };
        for (id, offset) in [-50, 100, 10_000, 20_030].into_iter().enumerate() {
            tx.send(Some(TradeUpdate::Market(Print {
                id: id as u64 + 1,
                ms: start + offset,
                price: 100.,
                volume: 1.,
            })))?;
        }
        let mut stream = super::super::Stream::from_raw(reader(ticks, rx)).await?;
        quotes.send(MarkEvent::Quote(quote(start - 10, 100.)))?;
        stream.align(start / 1000).await?;
        // A late seed, an exact opening mark and a future quote queued
        // ahead of delayed pre-close messages from the separate broadcast.
        quotes.send(MarkEvent::Quote(quote(start - 1, 5.)))?;
        quotes.send(MarkEvent::Quote(quote(start, 101.)))?;
        quotes.send(MarkEvent::Quote(quote(start + 9_900, 102.)))?;
        quotes.send(MarkEvent::Quote(quote(start + 10_000, 103.)))?;
        for (i, expected) in [
            vec![quote(start, 101.), quote(start + 9_900, 102.)],
            vec![quote(start + 10_000, 103.), quote(start + 19_000, 104.)],
        ]
        .into_iter()
        .enumerate()
        {
            let end = start + (i as i64 + 1) * 10_000;
            let print = stream.next.take().unwrap();
            stream.push(print, end / 1000)?;
            stream.read().await?;
            assert_eq!(stream.raw.marks_through(end - 1)?, expected);
            let bar = stream.close(end / 1000)?.bar;
            assert_eq!(bar.mark, Some(expected.last().unwrap().price));
            quotes.send(MarkEvent::Quote(quote(end - 1, 1.)))?;
            quotes.send(MarkEvent::Quote(quote(end - 130, 2.)))?;
            quotes.send(MarkEvent::Quote(quote(end + 9_000, 104.)))?;
        }
        assert!(stream.raw.marks_through(start + 20_100)?.is_empty());
        assert_eq!(stream.raw.latest_mark, Some(quote(start + 19_000, 104.)));
        Ok(())
    }

    #[test]
    fn a_late_quote_cannot_refresh_a_sealed_mark_or_hide_a_current_rollback() -> Result<()> {
        let end = 1_700_000_000_000;
        let (tx, marks) = broadcast::channel(8);
        let mut raw = reader(broadcast::channel(1).1, marks);
        let quote = |ms| Mark { ms, price: 100. };
        tx.send(MarkEvent::Quote(quote(end - 6_000)))?;
        raw.marks_through(end - 1)?;
        raw.seal_marks(end)?;
        tx.send(MarkEvent::Quote(quote(end - 1)))?;
        assert!(raw.marks_through(end + 9_999)?.is_empty());
        assert!(raw.seal_marks(end + 10_000).is_err());
        // Validation failed: this window must still accept valid updates.
        tx.send(MarkEvent::Quote(quote(end + 201)))?;
        assert_eq!(raw.marks_through(end + 300)?, [quote(end + 201)]);
        tx.send(MarkEvent::Quote(quote(end + 200)))?;
        assert!(raw.marks_through(end + 300).is_err());
        Ok(())
    }

    #[test]
    fn overlap_requires_matching_edges_and_order_but_accepts_sparse_ids() {
        let i = instrument();
        let feed = Feed::new(&i, 60).unwrap();
        let p = |id| Print {
            id,
            price: 100.,
            volume: 0.001,
            ms: 1700000000123,
        };
        let row = |id| json!({"contract":i.symbol,"id":id,"create_time_ms":1700000000.123,"size":"-0.1","price":"100"});
        let bytes = |v: Vec<Value>| serde_json::to_vec(&v).unwrap();
        let valid = bytes(vec![row(3), row(2), row(1)]);
        assert_eq!(
            feed.recover(&valid, p(1), Some(p(3))).unwrap(),
            [p(2), p(3)]
        );
        assert_eq!(
            feed.recover(&bytes(vec![row(3), row(1)]), p(1), Some(p(3)))
                .unwrap(),
            [p(3)]
        );
        for bad in [
            vec![row(3), row(2), row(4), row(1)],
            vec![row(2), row(1)],
            vec![row(3), row(2)],
            vec![row(3), row(2), row(2), row(1)],
        ] {
            assert!(feed.recover(&bytes(bad), p(1), Some(p(3))).is_err());
        }
        assert!(
            feed.recover(&valid, Print { price: 99., ..p(1) }, Some(p(3)))
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "public-only network probe for the four derivatives venues"]
    async fn verified_ticks_and_marks() -> Result<()> {
        use crate::workbench::tape::Source;
        use chrono::Utc;
        let mut all = tokio::task::JoinSet::new();
        for venue in ["gate", "okx", "bitget", "binance"] {
            all.spawn(async move {
                let inst = Source::Public.instrument(venue, "ETH_USDT").await?;
                let mut r = raw(&inst, 10)?;
                let start = Instant::now();
                let mut count = 0;
                let mut marks = 0;
                let mut prev = None;
                while start.elapsed() < Duration::from_secs(24) {
                    if let Some(p) = r.poll(Duration::from_millis(200)).await? {
                        ensure!(
                            prev.is_none_or(|a: Print| a.ms <= p.ms && a.id < p.id),
                            "逐笔乱序"
                        );
                        prev = Some(p);
                        count += 1;
                    }
                    let end = Utc::now().timestamp_millis();
                    marks += r.marks_through(end)?.len();
                    if count > 2 && marks >= 3 && start.elapsed() >= Duration::from_secs(4) {
                        r.check_mark(end + 1)?;
                        let anchor = prev.unwrap();
                        let next = timeout(Duration::from_secs(15), r.recv()).await??;
                        let feed = Feed::new(&inst, 60)?;
                        let recovered = recover_overlap(&feed, anchor, next, quotes::live_tail)
                            .await
                            .with_context(|| format!("{venue} 逐笔重叠核验失败"))?;
                        ensure!(
                            recovered.last() == Some(&next),
                            "{venue} 逐笔核验终点不匹配"
                        );
                        eprintln!(
                            "{venue} {count} prints, {marks} marks, {} verified beyond overlap",
                            recovered.len()
                        );
                        return Ok::<(), anyhow::Error>(());
                    }
                }
                anyhow::bail!("{venue}: {count} prints and {marks} marks");
            });
        }
        let mut failed = vec![];
        while let Some(job) = all.join_next().await {
            if let Err(e) = job? {
                failed.push(format!("{e:#}"));
            }
        }
        ensure!(failed.is_empty(), "{failed:?}");
        Ok(())
    }
}
