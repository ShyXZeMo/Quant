//! Formula-only, ordered OHLCV. The account stream is always the clock.
//! On a preview use only prints already observed with timestamps <= the
//! triggering print. A close additionally needs a successor on each leg.
use super::{BTreeMap, Bar, MarketGroup, Resolved, Source, Venue};
use crate::{
    domain::Instrument,
    exchange::public::trades::Print,
    workbench::{
        quotes,
        ticks::{self, Raw},
    },
};
use anyhow::{Context, Result};
use futures_util::future::join_all;
use std::time::Duration;
use tokio::{
    sync::mpsc,
    time::{Instant, timeout},
};

enum Update {
    Tick(Print),
    Unavailable(anyhow::Error),
    Fault(anyhow::Error),
}

/// Each leg has its own recovery loop. A slow standby must never hold
/// the account risk loop hostage while it repairs a socket overlap.
/// Bounded backpressure lets Raw detect and verify a lagging subscriber.
async fn watch(v: Venue, symbol: String, step: u32, sink: &mpsc::Sender<Update>) -> Result<()> {
    let mut failures = 0u32;
    let mut raw: Option<Raw> = None;
    let mut down = false;
    loop {
        let result = async {
            if raw.is_none() {
                let i = Source::Public.instrument(v.id(), &symbol).await?;
                raw = Some(ticks::raw(&i, step)?);
            }
            let reader = raw.as_mut().unwrap();
            let print = reader.poll(Duration::from_millis(300)).await?;
            Ok::<_, anyhow::Error>((print, reader.interrupted()))
        }
        .await;
        match result {
            Ok((Some(p), _)) => {
                failures = 0;
                down = false;
                if sink.send(Update::Tick(p)).await.is_err() {
                    break;
                }
            }
            Ok((None, Some(reason))) if !down => {
                down = true;
                if sink
                    .send(Update::Unavailable(
                        quotes::Unpublished(format!("{} {reason}", v.id())).into(),
                    ))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok((None, _)) => {}
            Err(e) if super::unavailable(&e) => {
                let delay = if crate::workbench::recovery::transient(&e) {
                    crate::workbench::recovery::backoff(&e, failures)
                } else {
                    Duration::from_secs(60)
                };
                if !down || failures.is_multiple_of(10) {
                    eprintln!(
                        "market_input venue={} symbol={symbol} unavailable=true attempt={} retry_ms={}",
                        v.id(),
                        failures + 1,
                        delay.as_millis()
                    );
                }
                if !down && sink.send(Update::Unavailable(e)).await.is_err() {
                    break;
                }
                down = true;
                failures = failures.saturating_add(1);
                tokio::time::sleep(delay).await;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

struct Leg {
    rx: mpsc::Receiver<Update>,
    head: Option<Print>,
    previous: Option<f64>,
    partial: Option<Bar>,
    down: bool,
    latest: Option<i64>,
}
impl Leg {
    fn new(rx: mpsc::Receiver<Update>) -> Self {
        Self {
            rx,
            head: None,
            previous: None,
            partial: None,
            down: false,
            latest: None,
        }
    }
    fn spawn(v: Venue, symbol: String, step: u32) -> Self {
        let (tx, rx) = mpsc::channel(4096);
        let plan = crate::workbench::feeds::Plan::capture();
        tokio::spawn(async move {
            tokio::select! {
                _=tx.closed()=>{},
                outcome=plan.scope(watch(v,symbol,step,&tx))=>{
                    if let Err(e)=outcome {let _=tx.send(Update::Fault(e)).await;}
                }
            }
        });
        Self::new(rx)
    }
    async fn peek(&mut self, deadline: Option<Instant>) -> Result<Option<Print>> {
        if let Some(p) = self.head {
            return Ok(Some(p));
        }
        let next = match self.rx.try_recv() {
            Ok(update) => update,
            Err(mpsc::error::TryRecvError::Disconnected) => anyhow::bail!("独立行情订阅意外结束"),
            Err(mpsc::error::TryRecvError::Empty) => {
                let Some(until) = deadline else {
                    return Ok(None);
                };
                let Ok(item) = tokio::time::timeout_at(until, self.rx.recv()).await else {
                    return Ok(None);
                };
                item.context("独立行情订阅意外结束")?
            }
        };
        match next {
            Update::Tick(p) => {
                self.down = false;
                self.head = Some(p);
                Ok(Some(p))
            }
            Update::Unavailable(error) => {
                self.down = true;
                Err(error)
            }
            Update::Fault(error) => Err(error),
        }
    }
    fn push(&mut self, p: Print, start: i64) {
        self.latest = Some(p.ms);
        if p.ms < start {
            self.previous = Some(p.price);
            return;
        }
        let b = Bar {
            ts: p.ms / 1000,
            open: p.price,
            high: p.price,
            low: p.price,
            close: p.price,
            volume: p.volume,
            ..Default::default()
        };
        if let Some(bars) = &mut self.partial {
            bars.extend(b);
        } else {
            self.partial = Some(b);
        }
    }

    async fn through(
        &mut self,
        start: i64,
        through: i64,
        deadline: Option<Instant>,
    ) -> Result<Option<Bar>> {
        let closing = deadline.is_some();
        while let Some(p) = self.peek(deadline).await? {
            if p.ms > through {
                break;
            }
            self.head = None;
            self.push(p, start);
        }
        // Never use a partially covered first interval after startup, or
        // let an old, stalled primary mask a fresh lower-priority feed.
        if self.previous.is_none()
            || self.down
            || self.head.is_none()
                && (closing
                    || self
                        .latest
                        .is_none_or(|t| through - t >= crate::workbench::recovery::ENTRY_MS))
        {
            return Ok(None);
        }
        Ok(self.partial.or_else(|| {
            self.previous.map(|p| Bar {
                open: p,
                high: p,
                low: p,
                close: p,
                ..Default::default()
            })
        }))
    }
    fn advance(&mut self) {
        if let Some(b) = self.partial.take() {
            self.previous = Some(b.close);
        }
    }
}

/// The same selector is used by multi-venue historical and live inputs.
/// A fallback is a different source, never a substitute execution print.
pub(in crate::workbench) struct Basket {
    group: Resolved,
    primary: Venue,
    legs: BTreeMap<Venue, Leg>,
    active: Option<Resolved>,
}

fn combine(selected: &Resolved, rows: &BTreeMap<Venue, Bar>, ts: i64) -> Result<Bar> {
    let mut b = Bar {
        ts,
        ..Default::default()
    };
    for venue in selected.candles() {
        let r = rows.get(&venue).context("缺少同步信号行情")?;
        super::accumulate(
            &mut b,
            r,
            selected.price.contains(&venue),
            selected.volume.contains(&venue),
        );
    }
    super::average(&mut b, selected.price.len())?;
    Ok(b)
}

impl Basket {
    pub fn selection(&self) -> Option<&Resolved> {
        self.active.as_ref()
    }
    pub async fn new(group: &Resolved, primary: &Instrument, step: u32) -> Result<Option<Self>> {
        let venue = primary.exchange.parse()?;
        if !group.changes_bars(venue) {
            return Ok(None);
        }
        let mut candidates = group.candles();
        candidates.remove(&venue);
        let mut legs = candidates
            .into_iter()
            .map(|v| (v, Leg::spawn(v, primary.symbol.clone(), step)))
            .collect::<BTreeMap<_, _>>();
        // Arm as soon as a valid selection has a left-hand print. A
        // currently unreachable standby remains subscribed and can return.
        timeout(Duration::from_secs(10), async {
            loop {
                let mut down = MarketGroup::new();
                for (&v, leg) in &mut legs {
                    match leg.peek(None).await {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            down.insert(v);
                        }
                        Err(e) if super::unavailable(&e) => {
                            if group.choose_bars(&[v].into()).is_none() {
                                return Err(e);
                            }
                            down.insert(v);
                        }
                        Err(e) => return Err(e),
                    }
                }
                if group.choose_bars(&down).is_some() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        })
        .await??;
        Ok(Some(Self {
            group: group.clone(),
            primary: venue,
            legs,
            active: None,
        }))
    }
    pub async fn sample(
        &mut self,
        bar: Bar,
        start: i64,
        at: i64,
        closing: bool,
    ) -> Result<Option<Bar>> {
        let mut rows = BTreeMap::from([(self.primary, bar)]);
        let through = at - i64::from(closing);
        // A quiet contract can trade a little after the boundary. A
        // mandatory leg may use part of the entry TTL to prove the close.
        // A standby must not delay a healthy primary. An explicit disconnect
        // still returns immediately and invalidates the old entry.
        let group = &self.group;
        let results = join_all(self.legs.iter_mut().map(|(&v, leg)| async move {
            let deadline = closing.then(|| {
                let required = group.choose_bars(&[v].into()).is_none();
                Instant::now() + Duration::from_millis(if required { 1800 } else { 180 })
            });
            (v, leg.through(start, through, deadline).await)
        }))
        .await;
        for (v, outcome) in results {
            match outcome {
                Ok(Some(row)) => {
                    rows.insert(v, row);
                }
                Ok(None) => {}
                Err(e) if super::unavailable(&e) => {
                    if closing && self.group.choose_bars(&[v].into()).is_none() {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let down = self
            .group
            .candles()
            .into_iter()
            .filter(|v| !rows.contains_key(v))
            .collect();
        let Some(chosen) = self.group.choose_bars(&down) else {
            if closing {
                return Err(quotes::Unpublished("独立信号逐笔成交".into()).into());
            }
            return Ok(None);
        };
        let joined = combine(&chosen, &rows, bar.ts)?;
        if closing {
            if self.active.as_ref() != Some(&chosen) {
                eprintln!(
                    "market_selection channel=trades at_ms={at} price={:?} volume={:?}",
                    chosen.price, chosen.volume
                );
                self.active = Some(chosen);
            }
            for leg in self.legs.values_mut() {
                leg.advance()
            }
        }
        Ok(Some(joined))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::sources::DataSources;
    #[test]
    fn aggregate_and_priority_never_supply_execution_fields() -> Result<()> {
        let s: DataSources = serde_json::from_str(
            r#"{"price":{"mode":"priority","exchanges":["okx","gate"]},"volume":{"mode":"custom","exchanges":["gate","binance"]}}"#,
        )?;
        let g = s.resolve(Venue::Gate, Venue::Gate);
        let row = |p| Bar {
            ts: 10,
            open: p,
            high: p,
            low: p,
            close: p,
            volume: p,
            mark: Some(500.),
            funding_bps: Some(100.),
            liquidity_lots: Some(8),
            ..Default::default()
        };
        let rows = [
            (Venue::Gate, row(100.)),
            (Venue::Okx, row(120.)),
            (Venue::Binance, row(80.)),
        ]
        .into();
        let b = combine(&g.choose_bars(&Default::default()).unwrap(), &rows, 10)?;
        assert_eq!((b.close, b.volume), (120., 180.));
        assert_eq!(
            (b.liquidity_lots, b.funding_bps, b.mark),
            (None, None, None)
        );
        assert_eq!(
            combine(&g.choose_bars(&[Venue::Okx].into()).unwrap(), &rows, 10)?.close,
            100.
        );
        assert!(g.choose_bars(&[Venue::Binance].into()).is_none());
        Ok(())
    }

    fn print(id: u64, ms: i64, price: f64) -> Update {
        Update::Tick(Print {
            id,
            ms,
            price,
            volume: 1.,
        })
    }
    fn account(ts: i64) -> Bar {
        Bar {
            ts,
            open: 100.,
            high: 100.,
            low: 100.,
            close: 100.,
            volume: 2.,
            mark: Some(101.),
            ..Default::default()
        }
    }
    fn basket(mode: &str) -> Result<(Basket, mpsc::Sender<Update>)> {
        let s: DataSources = serde_json::from_value(
            serde_json::json!({"price":{"mode":mode,"exchanges":["okx","gate"]},"volume":{"mode":"account"}}),
        )?;
        let (tx, rx) = mpsc::channel(16);
        Ok((
            Basket {
                group: s.resolve(Venue::Gate, Venue::Gate),
                primary: Venue::Gate,
                legs: BTreeMap::from([(Venue::Okx, Leg::new(rx))]),
                active: None,
            },
            tx,
        ))
    }
    #[tokio::test]
    async fn delayed_priority_leg_rejoins_without_lookahead_or_crossing_close() -> Result<()> {
        let (mut b, tx) = basket("priority")?;
        let mut rec = crate::workbench::recovery::Recovery::default();
        tx.try_send(print(1, 9900, 111.)).unwrap();
        tx.try_send(print(2, 11000, 112.)).unwrap();
        tx.try_send(print(3, 12000, 115.)).unwrap();
        let preview = b.sample(account(11), 10000, 11001, false).await?.unwrap();
        assert_eq!(
            (preview.close, preview.volume, preview.mark),
            (112., 2., None)
        );
        tx.try_send(Update::Unavailable(
            quotes::Unpublished("okx".into()).into(),
        ))
        .unwrap();
        let fallback = b.sample(account(20), 10000, 20000, true).await?.unwrap();
        assert_eq!(fallback.close, 100.);
        assert_eq!(b.active.as_ref().unwrap().price, [Venue::Gate].into());
        // The backfilled tail at 19.999 is a previous close, never this window's high.
        for p in [
            print(4, 19999, 999.),
            print(5, 20001, 122.),
            print(6, 21600, 125.),
            print(7, 30000, 888.),
        ] {
            tx.try_send(p).unwrap();
        }
        let restored = b.sample(account(30), 20000, 30000, true).await?.unwrap();
        assert_eq!(
            (
                restored.open,
                restored.high,
                restored.close,
                restored.volume
            ),
            (122., 125., 125., 2.)
        );
        assert_eq!(b.active.as_ref().unwrap().price, [Venue::Okx].into());
        let next = b.sample(account(30), 30000, 30000, false).await?.unwrap();
        assert_eq!(next.close, 888.);
        rec.inputs(false, 10000).await;
        rec.resume(None, 20000).await?;
        assert!(rec.active());
        rec.inputs(true, 30000).await;
        rec.resume(None, 30000).await?;
        assert!(!rec.active() && rec.blocked(20000, 5000));
        Ok(())
    }
    #[tokio::test]
    async fn ordinary_publication_delay_is_not_a_disconnect_or_a_future_fill() -> Result<()> {
        let (mut b, tx) = basket("custom")?;
        tx.try_send(print(1, 9900, 111.)).unwrap();
        tx.try_send(print(2, 11000, 122.)).unwrap();
        let later = async {
            tokio::time::sleep(Duration::from_millis(330)).await;
            tx.try_send(print(3, 20400, 900.)).unwrap();
        };
        let mut rec = crate::workbench::recovery::Recovery::default();
        let (out, ()) = tokio::join!(
            rec.attempt(
                "独立信号采样",
                20000,
                None,
                b.sample(account(20), 10000, 20000, true)
            ),
            later
        );
        assert_eq!(out?.flatten().unwrap().close, 111.);
        assert!(!rec.active());
        assert_eq!(b.legs[&Venue::Okx].head.unwrap().id, 3);
        Ok(())
    }

    #[tokio::test]
    async fn mandatory_leg_must_complete_before_advancing_and_never_counts_twice() -> Result<()> {
        let (mut b, tx) = basket("custom")?;
        tx.try_send(print(1, 9950, 200.)).unwrap();
        tx.try_send(print(2, 10000, 122.)).unwrap();
        tx.try_send(Update::Unavailable(
            quotes::Unpublished("okx".into()).into(),
        ))
        .unwrap();
        let err = b.sample(account(20), 10000, 20000, true).await.unwrap_err();
        assert!(crate::workbench::recovery::transient(&err));
        assert!(b.active.is_none());
        tx.try_send(print(3, 18000, 132.)).unwrap();
        tx.try_send(print(4, 20000, 999.)).unwrap();
        let row = b.sample(account(20), 10000, 20000, true).await?.unwrap();
        assert_eq!(
            (row.open, row.high, row.low, row.close, row.volume),
            (111., 116., 111., 116., 2.)
        );
        Ok(())
    }
}
