//! Loss-sensitive subscribers use a bounded ordered stream, not the chart's
//! latest-value channel. A short disconnect can be repaired only with a
//! verified overlap of the same public contract. No cross-venue substitution.
use super::{Instrument, Print, Receiver, channel};
use crate::exchange::public::{Feed, precision::Mark};
use crate::workbench::quotes;
use anyhow::{Context, Result, ensure};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout},
};

pub(in crate::workbench) struct Raw {
    _keep: Receiver,
    stream: broadcast::Receiver<Option<Print>>,
    contract: Instrument,
    ready: VecDeque<Print>,
    last: Option<Print>,
    checked: Instant,
    marks: broadcast::Receiver<Mark>,
    head: Option<Mark>,
    latest_mark: Option<Mark>,
}

pub(in crate::workbench) fn raw(inst: &Instrument, step: u32) -> Result<Raw> {
    let (_keep, tx) = channel(inst, step, true)?;
    Ok(Raw {
        _keep,
        stream: tx.prints.subscribe(),
        contract: inst.clone(),
        ready: VecDeque::new(),
        last: None,
        checked: Instant::now(),
        marks: tx.marks.subscribe(),
        head: None,
        latest_mark: None,
    })
}

impl Raw {
    /// Merge by exchange time. Never feed the learner a mark that became
    /// visible after the print/close it is currently evaluating.
    pub fn marks_through(&mut self, through: i64) -> Result<Vec<Mark>> {
        let mut out = Vec::new();
        loop {
            let row = if let Some(v) = self.head.take() {
                v
            } else {
                match self.marks.try_recv() {
                    Ok(v) => v,
                    Err(broadcast::error::TryRecvError::Empty) => break,
                    Err(_) => anyhow::bail!("实时标记价订阅中断或积压"),
                }
            };
            if row.ms > through {
                self.head = Some(row);
                break;
            }
            ensure!(
                self.latest_mark.is_none_or(|old| row.ms >= old.ms),
                "实时标记价时钟倒退"
            );
            self.latest_mark = Some(row);
            out.push(row);
        }
        Ok(out)
    }
    pub fn check_mark(&self, end: i64) -> Result<Mark> {
        let mark = self.latest_mark.context("标记价格订阅尚无有效报价")?;
        ensure!(
            (1..=15000).contains(&(end - mark.ms)),
            "标记价格订阅缺少最近更新，收盘时间 {end}，最近一次更新时间 {}",
            mark.ms
        );
        Ok(mark)
    }

    pub async fn recv(&mut self) -> Result<Print> {
        loop {
            if let Some(p) = self.poll(Duration::from_secs(1)).await? {
                return Ok(p);
            }
        }
    }
    pub async fn poll(&mut self, wait: Duration) -> Result<Option<Print>> {
        if self.ready.is_empty() {
            match timeout(wait, self.stream.recv()).await {
                Ok(Ok(Some(p))) => {
                    if let Some(a) = self.last {
                        if p.id <= a.id {
                            ensure!(p.id != a.id || p == a, "同一成交编号的数据发生变化");
                            return Ok(None);
                        }
                        if self.contract.exchange != "bitget" && p.id != a.id + 1 {
                            self.repair(a, Some(p)).await?;
                        } else {
                            self.ready.push_back(p);
                        }
                    } else {
                        self.ready.push_back(p);
                    }
                }
                Ok(Ok(None) | Err(broadcast::error::RecvError::Lagged(_))) => {
                    if let Some(a) = self.last {
                        self.repair(a, None).await?
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => anyhow::bail!("逐笔订阅已关闭"),
                Err(_) => {
                    if self.checked.elapsed() >= Duration::from_secs(2)
                        && let Some(a) = self.last
                    {
                        self.repair(a, None).await?;
                    }
                }
            }
        }
        if let Some(p) = self.ready.pop_front() {
            ensure!(self.last.is_none_or(|a| p.ms >= a.ms), "逐笔补读时间倒退");
            self.last = Some(p);
            self.checked = Instant::now();
            Ok(Some(p))
        } else {
            Ok(None)
        }
    }
    async fn repair(&mut self, anchor: Print, required: Option<Print>) -> Result<()> {
        let feed = Feed::new(&self.contract, 60)?;
        let url = feed.recovery_url(anchor)?;
        let mut last = None;
        for delay in [0, 220, 600] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            let result = timeout(Duration::from_millis(1400), async {
                let bytes = if delay == 0 {
                    quotes::fetch(url.clone(), 1).await?
                } else {
                    quotes::live_tail(url.clone()).await?.into()
                };
                feed.recover(&bytes, anchor, required)
            })
            .await;
            match result {
                Ok(Ok(rows)) => {
                    self.ready.extend(rows);
                    self.checked = Instant::now();
                    return Ok(());
                }
                Ok(Err(e))
                    if e.is::<crate::market::collector::Throttled>()
                        || (e.is::<reqwest::Error>() && !quotes::temporary(&e)) =>
                {
                    return Err(e);
                }
                Ok(Err(e)) => last = Some(e),
                Err(_) => last = Some(anyhow::anyhow!("逐笔补读超时")),
            }
        }
        Err(last.unwrap()).context("逐笔缺口无法核实，停止推进")
    }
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

    fn reader(stream: broadcast::Receiver<Option<Print>>, marks: broadcast::Receiver<Mark>) -> Raw {
        Raw {
            _keep: tokio::sync::watch::channel(None).1,
            stream,
            contract: instrument(),
            ready: VecDeque::new(),
            last: None,
            checked: Instant::now(),
            marks,
            head: None,
            latest_mark: None,
        }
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
                marks.send(Mark {
                    ms: p.ms,
                    price: p.price + 0.5,
                })?;
                tx.send(Some(p))?;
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
    fn future_or_stale_marks_cannot_validate_a_close() -> Result<()> {
        let end = 1700000000000;
        let (tx, marks) = broadcast::channel(8);
        let mut raw = reader(broadcast::channel(1).1, marks);
        let quote = |ms| Mark { ms, price: 100. };
        tx.send(quote(end - 15001))?;
        tx.send(quote(end))?;
        assert_eq!(raw.marks_through(end - 1)?, [quote(end - 15001)]);
        assert!(raw.check_mark(end).is_err());
        assert_eq!(raw.marks_through(end)?, [quote(end)]);
        assert!(raw.check_mark(end).is_err());
        raw.check_mark(end + 10000)?;
        tx.send(quote(end - 1))?;
        assert!(raw.marks_through(end + 1).is_err());
        Ok(())
    }

    #[test]
    fn verifies_both_overlap_edges_size_precision_and_all_intervening_ids() {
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
        for bad in [
            vec![row(3), row(1)],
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
                        r.repair(prev.unwrap(), None).await?;
                        eprintln!(
                            "{venue} {count} prints, {marks} marks, {} verified beyond overlap",
                            r.ready.len()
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
