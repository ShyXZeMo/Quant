//! Replay raw prints through the ordinary strategy engine. A missing
//! interval can expose its open and eventual close, never a synthetic path.
use super::{
    Summary,
    calibrated::{self, Tape},
    history::Settlements,
    report::Details,
    seal,
};
use crate::{
    config::Job,
    domain::{Bar, fingerprint},
    engine::{Engine, Step},
    exchange::PaperBook,
    market::policy::{Matching, Ordered, Trigger},
    storage::Staging,
    strategy::Plan,
};
use anyhow::{Context, Result, ensure};
use std::path::Path;

struct Replay {
    clock: Ordered,
    plan: Plan,
    job: Job,
    engine: Engine,
    orders: PaperBook,
    trigger: Trigger,
    details: Details,
    settlements: Settlements,
}
impl Replay {
    fn activity(&mut self, ms: i64, event: Step) -> Result<()> {
        self.orders.track(&self.engine.account, ms, &event.orders);
        if !event.fills.is_empty() {
            self.settlements
                .observe(ms / 1000, &self.engine.account.stats);
        }
        if event.signal.is_some()
            || !event.orders.is_empty()
            || !event.cancelled.is_empty()
            || !event.fills.is_empty()
        {
            self.details.intrabar(event)?;
        }
        Ok(())
    }

    fn observe(
        &mut self,
        bar: Bar,
        ms: i64,
        volume: Option<f64>,
        first: bool,
        covered: bool,
    ) -> Result<()> {
        let trades = covered && self.clock.runtime.matching == Matching::Trades;
        let fills = if trades || first {
            self.orders.fill(
                &self.engine.account,
                &self.job,
                bar,
                ms,
                if trades { volume } else { None },
            )?
        } else {
            vec![]
        };
        let event = if covered && self.trigger.due(self.clock.runtime.evaluation, ms) {
            self.engine
                .ordered(&self.job, &self.plan, [bar, bar], ms, &fills)?
        } else if !fills.is_empty() {
            self.engine.receive(&self.job, bar, ms, &fills)?
        } else {
            return Ok(());
        };
        self.activity(ms, event)
    }

    fn close(&mut self, bar: Bar, empty: bool) -> Result<()> {
        let step = if empty {
            self.engine.idle(&self.job, &self.plan, bar, bar, &[])?
        } else {
            self.engine.advance(&self.job, &self.plan, bar, &[])?
        };
        self.orders
            .track(&self.engine.account, bar.ts * 1000, &step.orders);
        self.settlements.observe(bar.ts, &self.engine.account.stats);
        self.details.push(self.engine.samples, step)?;
        self.details.close_bar(bar);
        Ok(())
    }

    fn play(
        &mut self,
        tape: &mut Tape,
        from: i64,
        mut tick: impl FnMut(i64) -> Result<()>,
    ) -> Result<()> {
        let mut index = tape.bars.upper(from as f64)?;
        let mut trade = tape.trades.lower(from as f64 * 1e6)?;
        let mut cursor = from;
        let mut prior = if index > 0 {
            tape.bars.row(index - 1)?[1]
        } else {
            tape.marks.known(from as f64)?[1]
        };
        self.engine.last = Some(point(from, prior));
        let start = self.job.data.trade_from.context("缺少回放起点")?;
        let mut mark = tape.marks.upper(from as f64)?;
        let mut price = tape.marks.known(from as f64)?[1];
        let advance = |marks: &mut calibrated::Series<2>,
                       pos: &mut usize,
                       last: &mut f64,
                       at: f64|
         -> Result<()> {
            while *pos < marks.len {
                let [ts, value] = marks.row(*pos)?;
                if ts > at {
                    break;
                }
                *last = value;
                *pos += 1;
            }
            Ok(())
        };
        while cursor < self.clock.until {
            if self.engine.samples.is_multiple_of(1024) {
                tick(cursor)?;
            }
            let slot = ((cursor - tape.start) / tape.step) as usize;
            let covered = *tape.coverage.get(slot).context("回放超过归档边界")? == 1;
            let width = if covered { tape.step } else { tape.fallback };
            let end = cursor + width;
            ensure!(
                cursor % width == 0
                    && end <= self.clock.until
                    && (covered
                        || tape
                            .coverage
                            .get(slot..slot + (width / tape.step) as usize)
                            .is_some_and(|slots| !slots.contains(&1))),
                "估算 K 线覆盖了已知逐笔或区间边界"
            );
            let mut real = None;
            if index < tape.bars.len {
                let row = tape.bars.row(index)?;
                let ts = row[0] as i64;
                ensure!(ts >= end, "归档采样逆序");
                if ts == end {
                    index += 1;
                    real = Some(row);
                }
            }
            let width = width as u32;
            if width != self.job.data.interval_secs {
                self.plan.validate_interval(width)?;
                self.job.data.interval_secs = width;
                self.engine.retime(width);
            }
            let mut partial: Option<Bar> = None;
            if covered && cursor >= start {
                let lo = cursor as f64 * 1e6;
                if trade < tape.trades.len && tape.trades.row(trade)?[0] < lo {
                    trade = tape.trades.lower(lo)?;
                }
                while trade < tape.trades.len {
                    let [stamp, px, units] = tape.trades.row(trade)?;
                    if stamp >= end as f64 * 1e6 {
                        break;
                    }
                    let ms = stamp as i64 / 1000;
                    let mut print = point(ms / 1000, px);
                    print.volume = units;
                    advance(&mut tape.marks, &mut mark, &mut price, stamp / 1e6)?;
                    print.mark = Some(price);
                    let first = partial.is_none();
                    if let Some(b) = &mut partial {
                        b.extend(print);
                    } else {
                        partial = Some(print);
                    }
                    self.observe(partial.unwrap(), ms, Some(units), first, true)?;
                    trade += 1;
                }
            } else if cursor >= start
                && let Some(row) = real
                && row[2] < row[0]
            {
                // No access to the bar close, high, low or aggregate volume.
                advance(&mut tape.marks, &mut mark, &mut price, row[2])?;
                let ms = (row[2] * 1000.).floor() as i64;
                let mut open = point(ms / 1000, row[3]);
                open.mark = Some(price);
                self.observe(open, ms, None, true, false)?;
            }
            advance(&mut tape.marks, &mut mark, &mut price, end as f64)?;
            let mut bar = partial
                .or_else(|| {
                    real.map(|[_, close, _, open, high, low, volume]| Bar {
                        ts: end,
                        open,
                        high,
                        low,
                        close,
                        volume,
                        ..Default::default()
                    })
                })
                .unwrap_or_else(|| point(end, prior));
            bar.ts = end;
            bar.mark = Some(price);
            let cost = tape.funding.delta(cursor as f64, end as f64);
            bar.funding_bps = (cost != 0.).then_some(cost / price * 10000.);
            // Empty intervals settle marks and funding without creating fills.
            self.close(
                bar,
                partial.is_none() && (real.is_none() || bar.volume == 0.),
            )?;
            prior = bar.close;
            cursor = end;
        }
        Ok(())
    }
}

fn point(ts: i64, price: f64) -> Bar {
    Bar {
        ts,
        open: price,
        high: price,
        low: price,
        close: price,
        ..Default::default()
    }
}

pub(super) fn run(
    job: &Job,
    archives: &Path,
    output: &Path,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
    observe: super::Observe,
) -> Result<Summary> {
    let plan = job.compile()?;
    let clock = job.data.ordered.context("缺少执行时钟")?;
    let start = job.data.trade_from.context("缺少逐笔回测起点")?;
    let archive = job.data.archive.as_ref().context("缺少逐笔归档")?;
    let total = ((clock.until - start) / i64::from(job.data.interval_secs)) as u64;
    progress(0, total)?;
    let mut tape =
        calibrated::prices(&archives.join(archive), archive, job, || progress(0, total))?;
    let first = (start / 300 * 300).max(tape.start);
    if let Some(warm) = job.data.warmup_5m.last() {
        ensure!(warm.ts == first, "预热和归档边界不一致");
    }
    let stage = Staging::new(output)?;
    let dir = stage.path();
    let mut replay = Replay {
        clock,
        engine: Engine::new(job, &plan),
        job: job.clone(),
        plan,
        orders: PaperBook::default(),
        trigger: Trigger::default(),
        details: Details::new(dir, None, true, observe)?,
        settlements: Settlements::default(),
    };
    replay.play(&mut tape, first, |at| {
        progress(
            ((at - start).max(0) / i64::from(job.data.interval_secs)) as u64,
            total,
        )
    })?;
    replay.details.finish(dir)?;
    let digest = fingerprint(&(archive, start, clock))?;
    let summary = Summary::new(job, &replay.plan, &replay.engine, first, digest)?;
    seal(dir, job, &summary, replay.engine, replay.settlements)?;
    progress(total, total)?;
    stage.publish(output)?;
    Ok(summary)
}
