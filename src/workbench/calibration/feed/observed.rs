//! A closed 10-second window cannot be reconstructed from minute candles.
//! The calibration worker shares one bounded public tape per instrument,
//! independent of workspaces, portfolios and private exchange clients.
use super::{Bar, Batch, Candles, Compiled, Index, Market, rates};
use crate::workbench::{
    layered::markets::Markets,
    recovery::{self, Recovery},
    tape::Source,
    ticks::CLOSE_LAG_MS,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    task::JoinHandle,
    time::{sleep, timeout},
};

const STEP: i64 = 10;
const KEEP: usize = 720;

#[derive(Clone, Copy)]
struct Sample {
    bar: Bar,
    first: f64,
    prior: f64,
}

#[derive(Clone, Default)]
pub(in crate::workbench::calibration) struct Tape(Arc<Mutex<VecDeque<Sample>>>);
impl Tape {
    fn push(&self, sample: Sample) {
        let mut rows = self.0.lock().unwrap();
        if let Some(prev) = rows.back() {
            if sample.bar.ts <= prev.bar.ts {
                return;
            }
            if prev.bar.ts + STEP != sample.bar.ts || prev.bar.mark != Some(sample.prior) {
                rows.clear();
            }
        }
        if rows.len() >= KEEP {
            rows.pop_front();
        }
        rows.push_back(sample);
    }
    /// A freshly started recorder cannot cover a bucket that already
    /// closed. Keep it alive without opening a checkpoint or filing a
    /// failed refresh while it is still collecting its first window.
    pub fn covers(&self, end: i64) -> bool {
        let rows = self.0.lock().unwrap();
        end % STEP == 0
            && rows.front().is_some_and(|first| first.bar.ts <= end)
            && rows.back().is_some_and(|last| last.bar.ts >= end)
    }
    fn slice(&self, last: i64, end: i64) -> Result<Batch> {
        let rows = self.0.lock().unwrap();
        let range = rows.iter().filter(|r| r.bar.ts > last && r.bar.ts <= end);
        let first = range
            .clone()
            .next()
            .context("正在等待第一个完整的逐笔窗口")?;
        ensure!(
            range.clone().next_back().is_some_and(|r| r.bar.ts == end),
            "逐笔行情尚未覆盖目标收盘"
        );
        let start = first.bar.ts - STEP;
        let initial = Bar {
            ts: start,
            close: first.prior,
            ..Default::default()
        };
        let mut batch = Batch {
            start,
            bars: vec![],
            marks: vec![initial],
            funding: vec![],
            openings: Some(vec![]),
        };
        for r in range {
            batch.bars.push(r.bar);
            batch.openings.as_mut().unwrap().push(r.first);
            batch.marks.push(Bar {
                ts: r.bar.ts,
                close: r.bar.mark.context("采样缺少标记价格")?,
                ..Default::default()
            });
        }
        Ok(batch)
    }
    pub async fn gather(
        &self,
        i: &Index,
        c: &Compiled,
        m: &mut Market,
        last: i64,
        until: i64,
    ) -> Result<Batch> {
        let mut batch = self.slice(last, until)?;
        let prime = batch.start > last;
        if prime {
            *m = Market::default();
        }
        let inst = super::contract(&i.symbol, &i.venue, 1.)?;
        let (funding, ()) = tokio::try_join!(
            rates(&inst, batch.start, until),
            Candles::Native.auxiliary(i, c, m, batch.start, until, prime)
        )?;
        batch.funding = funding;
        Ok(batch)
    }
    async fn observe(&self, venue: &str, symbol: &str, once: bool) -> Result<i64> {
        let inst = Source::Public.instrument(venue, symbol).await?;
        let mut markets = Markets::new(&inst, &inst, STEP as u32).await?;
        let mut start = markets.start(STEP);
        let (_, mut prior, _) = markets.align(start, STEP).await?;
        let mut rec = Recovery::default();
        loop {
            let end = start + STEP;
            loop {
                markets.poll(&mut rec, None, end).await?;
                let stream = &mut markets.execution;
                let Some(p) = stream.next else { continue };
                if p.ms >= end * 1000 {
                    break;
                }
                ensure!(p.ms >= start * 1000, "逐笔时间倒退");
                stream.next = None;
                stream.push(p, end)?;
            }
            let delay = end * 1000 + CLOSE_LAG_MS - Utc::now().timestamp_millis();
            if delay > 0 {
                sleep(Duration::from_millis(delay as u64)).await;
            }
            markets.execution.raw.marks_through(end * 1000 - 1)?;
            let (window, _, held) = markets.close_windows(&mut rec, None, end, STEP).await?;
            // Live guards can temporarily carry the last valuation. The
            // training archive must contain independently verified marks.
            ensure!(!held, "该窗口缺少可核实的标记价格，暂不更新校准");
            markets.caught_up(&mut rec, None, end, STEP).await?;
            let (bar, first) = (window.bar, window.first);
            bar.validate(STEP as u32)?;
            self.push(Sample { bar, first, prior });
            if once {
                return Ok(end);
            }
            prior = bar.mark.context("采样缺少标记价格")?;
            start = end;
        }
    }
    pub async fn once(i: &Index) -> Result<(Self, i64)> {
        let tape = Self::default();
        let end = timeout(
            Duration::from_secs(90),
            tape.observe(&i.venue, &i.symbol, true),
        )
        .await
        .context("单次采样未能在限时内核验完整窗口")??;
        Ok((tape, end))
    }
}

struct Feed {
    tape: Tape,
    task: JoinHandle<()>,
    used: bool,
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Default)]
pub(in crate::workbench::calibration) struct Recorders(HashMap<(String, String), Feed>);
impl Recorders {
    pub fn get(&mut self, i: &Index) -> Option<Tape> {
        if !required(i) {
            return None;
        }
        let key = (i.venue.clone(), i.symbol.clone());
        let feed = self.0.entry(key.clone()).or_insert_with(|| {
            let tape = Tape::default();
            let recorder = tape.clone();
            let task = tokio::spawn(async move {
                let mut failures = 0u32;
                loop {
                    let start = tokio::time::Instant::now();
                    if let Err(e) = recorder.observe(&key.0, &key.1, false).await {
                        if start.elapsed() >= Duration::from_secs(30) {
                            failures = 0;
                        }
                        let wait = if recovery::transient(&e) {
                            recovery::backoff(&e, failures)
                        } else {
                            Duration::from_secs(15)
                        };
                        failures = failures.saturating_add(1);
                        eprintln!(
                            "market_recorder venue={} symbol={} attempt={} retry_ms={}",
                            key.0,
                            key.1,
                            failures,
                            wait.as_millis()
                        );
                        sleep(wait).await;
                    }
                }
            });
            Feed {
                tape,
                task,
                used: true,
            }
        });
        feed.used = true;
        Some(feed.tape.clone())
    }
    pub fn sweep(&mut self) {
        self.0.retain(|_, f| std::mem::take(&mut f.used));
    }
}
pub(in crate::workbench::calibration) fn required(i: &Index) -> bool {
    i.interval == STEP as u32
        && super::capable(&i.venue, i.interval)
        && !super::native(&i.venue, i.interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(ts: i64, price: f64, prior: f64) -> Sample {
        Sample {
            bar: Bar {
                ts,
                open: price,
                high: price,
                low: price,
                close: price,
                volume: 1.,
                mark: Some(price),
                ..Default::default()
            },
            prior,
            first: ts as f64 - 9.75,
        }
    }
    #[test]
    fn only_contiguous_confirmed_windows_survive_and_restart_is_incremental() -> Result<()> {
        let tape = Tape::default();
        assert!(!tape.covers(10));
        tape.push(sample(10, 101., 100.));
        tape.push(sample(20, 102., 101.));
        tape.push(sample(20, 900., 900.));
        tape.push(sample(30, 103., 102.));
        assert!(tape.covers(20));
        assert!(tape.covers(30));
        assert!(!tape.covers(25));
        assert!(!tape.covers(40));
        let batch = tape.slice(10, 20)?;
        assert_eq!(batch.start, 10);
        assert_eq!(batch.openings.unwrap(), [10.25]);
        assert_eq!(batch.marks[0].close, 101.);
        assert_eq!(batch.bars[0].close, 102.);
        assert_eq!(batch.bars.len(), 1);
        assert!(tape.slice(0, 40).is_err());
        tape.push(sample(50, 105., 104.));
        assert!(!tape.covers(30));
        assert!(tape.covers(50));
        let batch = tape.slice(30, 50)?;
        assert_eq!(batch.start, 40);
        assert_eq!(batch.marks.len(), 2);
        assert!(tape.slice(20, 30).is_err());
        tape.push(sample(60, 106., 85.));
        assert_eq!(tape.slice(0, 60)?.start, 50);
        for ts in 7..=750 {
            tape.push(sample(10 * ts, 100. + ts as f64, 99. + ts as f64));
        }
        assert_eq!(tape.slice(0, 7500)?.bars.len(), KEEP);
        Ok(())
    }
    #[tokio::test]
    #[ignore = "public prints only"]
    async fn actual_closed_windows_can_advance_calibration_without_an_account() -> Result<()> {
        let sample = |venue: &'static str| async move {
            let tape = Tape::default();
            let end = tape.observe(venue, "ETH_USDT", true).await?;
            let batch = tape.slice(end - STEP, end)?;
            ensure!(
                batch.bars.len() == 1 && batch.marks.len() == 2,
                "未覆盖完整观测"
            );
            let first = batch.openings.unwrap()[0];
            ensure!(
                first >= batch.start as f64 && first < end as f64,
                "首笔时间越界"
            );
            eprintln!("verified {venue} public observation at {end}");
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(sample("okx"), sample("bitget"), sample("binance"))?;
        Ok(())
    }
}
