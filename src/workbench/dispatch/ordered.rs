//! Loss-sensitive direct execution. The public signal feed, candle builder,
//! evaluator and broker share ordering, but have separate watermarks.
use super::{
    Access, Account, Batch, Guards, Job, Order, PositionMode, Protection, Recovery, Research,
    Result, Runner, Session, Source, Store, Task, Trader, ensure, recovery,
};
use crate::{
    config::JOB_FORMAT,
    domain::{Bar, Instrument},
    market::policy::{Matching, Runtime, Trigger},
    trading::ExternalFill,
    workbench::{
        calibration::feed, connected, cross, direct, layered::markets::Markets, quotes,
        ticks::CLOSE_LAG_MS,
    },
};
use anyhow::Context;
use chrono::Utc;
use tokio::time::{Duration, Instant, sleep};

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub(in crate::workbench) async fn execute(
    db: &Store,
    task: &Task,
    a: &Access,
    account: Account,
    run: Research,
    report: Option<Job>,
) -> Result<()> {
    if !task.current(db).await? {
        return Ok(());
    }
    let mut recovery = Recovery::new(db, task, &run.exchange);
    let mut warm = recovery
        .prepare("逐笔策略预热", || Warm::prepare(&run, report.clone()))
        .await?;
    let trader = Trader::open(
        db,
        &task.workspace,
        &format!("desk-{}", task.id),
        &warm.job,
        task.remote,
        false,
    )
    .await?;
    let mode = PositionMode::required(warm.job.strategy.hedge);
    let runner = if task.remote {
        let leverage = warm.job.strategy.leverage;
        let runner = connected::runner(db, task, a, account, &run, leverage).await?;
        if !task.current(db).await? {
            return Ok(());
        }
        Some(runner)
    } else {
        None
    };
    // A long exchange candle can take longer than the 180s one-use
    // settings permit. Consume it after local validation, before waiting
    // for that boundary, and do a fresh read-only check just before arming.
    let long_wait = warm.job.data.interval_secs > 60;
    if long_wait && let Some(runner) = &runner {
        runner
            .prepare_settings(
                &run.symbol,
                mode,
                warm.job.strategy.leverage,
                warm.job.simulation.capital,
            )
            .await?;
    }
    if !task.preparing(db, "aligning").await? {
        return Ok(());
    }
    while recovery
        .preparing("启动采样对齐", Box::pin(warm.align()))
        .await?
        .is_none()
    {
        warm.markets = recovery
            .prepare("逐笔重订阅", || {
                Markets::new(&warm.job.instrument, &warm.signal, warm.step)
            })
            .await?;
    }
    recovery.resume(None, now()).await?;
    let mut desk = warm.arm(trader, runner, mode).await?;
    desk.recovery = recovery;
    if let Some(runner) = &desk.runner {
        if !task.current(db).await? {
            return Ok(());
        }
        let job = desk.session.job();
        if long_wait {
            runner
                .verify_settings(
                    &run.symbol,
                    mode,
                    job.strategy.leverage,
                    job.simulation.capital,
                )
                .await?;
        } else {
            runner
                .prepare_settings(
                    &run.symbol,
                    mode,
                    job.strategy.leverage,
                    job.simulation.capital,
                )
                .await?;
        }
    }
    if !task.activate(db, Some("streaming")).await? {
        return Ok(());
    }
    if let Some(runner) = &desk.runner {
        desk.session
            .use_funding(crate::workbench::funding::connected(
                &desk.session.job().instrument,
                runner,
            )?)?;
    }
    let mut checked = Instant::now();
    loop {
        if checked.elapsed() >= Duration::from_millis(400) {
            if !task.current(db).await? {
                return Ok(());
            }
            checked = Instant::now();
        }
        if desk.next().await?
            && !desk.recovery.active()
            && !task.feed(db, Some("streaming")).await?
        {
            return Ok(());
        }
    }
}

struct Warm {
    job: Job,
    signal: Instrument,
    markets: Markets,
    runtime: Runtime,
    step: u32,
}
impl Warm {
    async fn prepare(run: &Research, report: Option<Job>) -> Result<Self> {
        let (plan, simulation) = match &report {
            Some(old) => (old.compile()?, old.simulation.clone()),
            None => {
                let (plan, simulation) = run.execution()?;
                direct::supported(&plan.strategy)?;
                (plan, simulation)
            }
        };
        let runtime = run.execution_clock(&plan.strategy);
        let step = run.sample_seconds;
        let instrument = Source::Public
            .instrument(&run.exchange, &run.symbol)
            .await?;
        if let Some(job) = &report {
            ensure!(
                instrument == job.instrument
                    && step == job.data.interval_secs
                    && job.data.references.is_empty()
                    && job.strategy.events.is_none(),
                "合约规格、采样或信号依据不支持跟随，请重新核对"
            );
        }
        let signal = if run.signal_exchange() == run.exchange {
            instrument.clone()
        } else {
            Source::Public
                .instrument(run.signal_exchange(), &run.symbol)
                .await?
        };
        // Standalone indicators can be primed from closed native candles.
        // Never expand a one-minute bar into guessed sub-minute prices.
        let mut prefix = run.clone();
        prefix.sample_seconds = if feed::native(&signal.exchange, step) {
            step
        } else {
            60
        };
        let data = direct::activation_data(&mut prefix, &Source::Public, &plan, &signal).await?;
        let markets = Markets::new(&instrument, &signal, step).await?;
        let job = Job {
            format: JOB_FORMAT.into(),
            strategy: plan.strategy,
            simulation,
            instrument,
            data,
            basis: report.and_then(|job| job.basis),
        };
        job.compile()?;
        Ok(Self {
            job,
            signal,
            markets,
            runtime,
            step,
        })
    }
    async fn align(&mut self) -> Result<()> {
        let native = self.job.data.interval_secs;
        let start = self.markets.start(i64::from(native));
        let from = self.job.data.trade_from.context("启动缺少预热边界")?;
        let (_, _, _) = self.markets.align(start, i64::from(native)).await?;
        let extension = async {
            let edge = start - i64::from(native);
            ensure!(edge >= from, "预热边界不晚于准备时点");
            // Opening two subscriptions can span more than one candle.
            // Fetch the last close with the publication-aware reader even
            // when several older closes must be appended before it.
            let (mut bars, last) = tokio::try_join!(
                quotes::recent(&self.signal, native, from, edge),
                quotes::closed(&self.signal, native, edge)
            )?;
            bars.push(last);
            Ok(bars)
        };
        let (bars, linked, interest) = tokio::try_join!(
            extension,
            cross::collect(
                &Source::Public,
                &self.signal,
                &self.job.strategy,
                from,
                start
            ),
            crate::workbench::interest::next(&self.job, &self.signal, from, start, None)
        )?;
        quotes::continuous(&bars, native, from, start)?;
        self.job.data.bars.extend(bars);
        self.job.data.cross.extend(linked);
        self.job.data.open_interest.extend(interest);
        self.job.data.trade_from = Some(start);
        Ok(())
    }
    async fn arm(
        self,
        trader: Trader,
        runner: Option<Runner<'_>>,
        _mode: PositionMode,
    ) -> Result<Desk<'_>> {
        let mut session = Session::ordered(trader, self.job, self.step).await?;
        if runner.is_none() {
            session.use_funding(crate::workbench::funding::start(&session.job().instrument))?;
        }
        Ok(Desk {
            session,
            runner,
            guards: Guards::default(),
            recovery: Recovery::default(),
            markets: self.markets,
            signal: self.signal,
            runtime: self.runtime,
            trigger: Trigger::default(),
            receipts: vec![],
            checked: Instant::now(),
        })
    }
}

struct Desk<'a> {
    session: Session,
    runner: Option<Runner<'a>>,
    guards: Guards,
    recovery: Recovery,
    markets: Markets,
    signal: Instrument,
    runtime: Runtime,
    trigger: Trigger,
    receipts: Vec<ExternalFill>,
    checked: Instant,
}
impl Desk<'_> {
    async fn submit(&mut self, orders: Vec<Order>, bar: Bar, ms: i64) -> Result<()> {
        if let Some(r) = &self.runner {
            let batch = Batch {
                orders,
                price: bar.close,
                observed: ms,
                ttl: recovery::ENTRY_MS,
            };
            r.place(
                &mut self.session,
                &mut self.guards,
                &mut self.receipts,
                &mut self.recovery,
                batch,
            )
            .await?;
        }
        Ok(())
    }
    async fn next(&mut self) -> Result<bool> {
        let start = self.session.last();
        let step = i64::from(self.session.job().data.interval_secs);
        let end = start + step;
        let check = self
            .runner
            .as_ref()
            .map(|r| Protection::ordinary(r, &self.session, &self.guards, &self.receipts))
            .transpose()?;
        self.markets
            .poll(&mut self.recovery, check.as_ref(), end)
            .await?;
        let Some((p, signal)) = self.markets.next() else {
            return Ok(false);
        };
        if p.ms >= end * 1000 {
            let lag = end * 1000 + CLOSE_LAG_MS - now();
            if lag > 0 {
                sleep(Duration::from_millis(lag as u64)).await;
            }
            self.close(start, end).await?;
            return Ok(true);
        }
        ensure!(p.ms >= start * 1000, "收盘后收到上一周期的成交");
        let lag = p.ms - now();
        if lag > 0 {
            sleep(Duration::from_millis(lag as u64)).await;
        }
        self.markets.execution.raw.marks_through(p.ms)?;
        if let Some(s) = &mut self.markets.signal {
            s.raw.marks_through(p.ms)?;
        }
        self.markets
            .observed(&mut self.recovery, check.as_ref(), p.ms)
            .await?;
        let shared = self.markets.signal.is_none();
        let tape = if signal {
            self.markets.signal.as_mut().unwrap()
        } else {
            &mut self.markets.execution
        };
        let first = tape.first.is_none();
        tape.next = None;
        tape.push(p, end)?;
        let due = (shared || signal) && self.trigger.due(self.runtime.evaluation, p.ms);
        let sample = if due { Some(tape.forming(p.ms)?) } else { None };
        let bar = self.markets.execution.latest(p.ms)?;
        let fills = if self.runner.is_some() {
            // A returned exchange fill can postdate a buffered trade.
            // Never give the earlier quote access to such a receipt.
            if self
                .receipts
                .iter()
                .any(|f| f.receipt.visible_at > bar.visible())
            {
                return Ok(false);
            }
            std::mem::take(&mut self.receipts)
        } else if !signal && (self.runtime.matching == Matching::Trades || first) {
            let units = (self.runtime.matching == Matching::Trades).then_some(p.volume);
            self.session.paper_fills(bar, p.ms, units, p.id)?
        } else {
            vec![]
        };
        self.session
            .risk_only(self.recovery.blocked(p.ms, recovery::ENTRY_MS));
        let orders = self.session.print(bar, sample, p.ms, fills).await?;
        self.submit(orders, bar, p.ms).await?;
        Ok(false)
    }
    async fn close(&mut self, start: i64, end: i64) -> Result<()> {
        self.markets.execution.raw.marks_through(end * 1000 - 1)?;
        if let Some(s) = &mut self.markets.signal {
            s.raw.marks_through(end * 1000 - 1)?;
        }
        let check = self
            .runner
            .as_ref()
            .map(|r| Protection::ordinary(r, &self.session, &self.guards, &self.receipts))
            .transpose()?;
        self.markets
            .observed(&mut self.recovery, check.as_ref(), end * 1000 - 1)
            .await?;
        let (execution, observed, _) = self
            .markets
            .close_windows(&mut self.recovery, check.as_ref(), end, end - start)
            .await?;
        let mut bar = execution.bar;
        let signal = observed.bar;
        let job = self.session.job();
        let (linked, interest) = self
            .recovery
            .read("信号和持仓量", end * 1000, check.as_ref(), || async {
                tokio::try_join!(
                    cross::collect(&Source::Public, &self.signal, &job.strategy, start, end),
                    crate::workbench::interest::next(job, &self.signal, start, end, None)
                )
            })
            .await?;
        if self.runner.is_some()
            && (!self.receipts.is_empty() || self.checked.elapsed() >= Duration::from_secs(10))
        {
            self.recovery
                .audit(check.as_ref(), end * 1000, !self.recovery.active())
                .await?;
            self.checked = Instant::now();
        }
        self.session.append_interest(interest)?;
        self.session.set_cross(linked);
        self.session
            .risk_only(self.recovery.blocked(end * 1000, recovery::ENTRY_MS));
        bar.visible_at = Some(end.max(now() / 1000));
        let orders = self
            .session
            .advance_on(bar, signal, std::mem::take(&mut self.receipts))
            .await?;
        self.submit(orders, bar, end * 1000).await?;
        let check = self
            .runner
            .as_ref()
            .map(|r| Protection::ordinary(r, &self.session, &self.guards, &self.receipts))
            .transpose()?;
        self.markets
            .caught_up(&mut self.recovery, check.as_ref(), end, end - start)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::catalog::Catalog;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "unsigned public market, private temporary paper ledger only"]
    async fn public_ordinary_clock() -> Result<()> {
        let name = std::env::var("QX_PUBLIC_PROFILE").unwrap_or_else(|_| "A3-1".into());
        let lib = Catalog::default();
        let profile = lib.find(&name).context("未找到测试策略")?.clone();
        let step = std::env::var("QX_PUBLIC_STEP")?.parse::<u32>()?;
        let n = std::env::var("QX_PUBLIC_INTERVALS")?.parse::<i64>()?;
        let venue = std::env::var("QX_PUBLIC_VENUE")?;
        let run: Research = serde_json::from_value(json!({
            "profile":profile,"exchange":venue,"symbol":"ETH_USDT",
            "runtime":{"evaluation":std::env::var("QX_PUBLIC_EVALUATION")?,"matching":std::env::var("QX_PUBLIC_MATCHING")?},
            "signal_source":std::env::var("QX_PUBLIC_SIGNAL").unwrap_or_else(|_|"account".into()),
            "sample_seconds":step,"source":"public","research_settings":{},"rolling_snapshot":false,
            "start":"","end":"","from":0,"until":0
        }))?;
        let temp = tempfile::tempdir()?;
        let db = Store::open(temp.path()).await?;
        let mut warm = Warm::prepare(&run, None).await?;
        let trader = Trader::open(&db, "audit", "audit-paper", &warm.job, false, false).await?;
        let mode = PositionMode::required(warm.job.strategy.hedge);
        warm.align().await?;
        let mut desk = warm.arm(trader, None, mode).await?;
        let start = desk.session.last();
        for i in 1..=n {
            while !desk.next().await? {}
            assert_eq!(desk.session.last(), start + i * i64::from(step));
            eprintln!(
                "verified public interval {i}, close lag {} ms",
                now() - desk.session.last() * 1000
            );
        }
        Ok(())
    }
}
