//! Recompute chart directions from verified observations using the same
//! strategy compiler as public history. No live or order state is imported.
use super::super::{
    Signals, State,
    directions::{History, Observer},
    feed, persist, repair,
};
use super::{
    Access, Computed, DAY, Head, Job, Lane, Path, Replayed, Result, Source, Store, ensure,
    fingerprint, queue,
};
use crate::{
    learning::{
        PriceModel,
        runner::{Cursor, Sink},
    },
    workbench::calibration::{history_model, stream},
    workbench::{contracts, history::cache::Cache},
};
use anyhow::Context;

// Only original, matching OHLCV can be read locally. Every confirmation is
// computed again with the current plan and cache identity. No signals.json,
// live checkpoint, calibration ledger or backtest artifact is read or written.
pub(super) fn calculate(src: &Source, job: &Job, dir: &Path) -> Result<bool> {
    ensure!(
        job.lane == Lane::Tape
            && super::local_prices(src, &job.venue)?
            && job.key == super::chart_key(src, &job.venue)?
            && (job.start, job.end) == (src.bundle.index.start, src.bundle.index.until),
        "图表行情和策略来源不匹配"
    );
    if Computed::read(dir, job)?.is_some() {
        return Ok(true);
    }
    let c = &src.program;
    let market = src.bundle.read(c)?;
    let m = &c.profile.execution_modules.context;
    let pipeline = c
        .recipe
        .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?;
    let mut cursor = Cursor::new(&pipeline)?;
    let mut history = History::new(job.start);
    let mut recent = Signals::default();
    let mut out = Observer {
        history: Some(&mut history),
        recent: &mut recent,
    };
    stream::scan(
        &src.bundle,
        &pipeline,
        &market.sources(),
        &mut cursor,
        &mut out,
        &mut |_| Ok(()),
    )?;
    for active in cursor.references() {
        out.changed(active)?;
    }
    ensure!(cursor.last == job.end, "图表计算未覆盖完整行情");
    history.checked(job.start, job.end)?;
    let data = Computed {
        key: job.key.clone(),
        digest: fingerprint(&(&job.key, &history))?,
        history,
    };
    queue::save(&dir.join("computed.json"), &data)?;
    Ok(true)
}

fn resume(src: &Source, job: &Job, dir: &Path, prev: Option<&Head>) -> Result<(State, bool)> {
    if let Some(head) = prev {
        let mut state = State::restore(dir, head, job.start)?;
        state.history = Some(head.history.clone().context("图表计算未保存覆盖范围")?);
        return Ok((state, false));
    }
    let m = &src.program.profile.execution_modules.context;
    let pipeline = src.program.recipe.compile(
        &src.program.plan,
        m.lot_size,
        m.tick_size,
        i64::from(src.bundle.index.interval),
    )?;
    let mut cursor = Cursor::new(&pipeline)?;
    cursor.last = job.start;
    Ok((
        State {
            cursor,
            market: Default::default(),
            history: Some(History::new(job.start)),
            recent: Signals::default(),
            gaps: vec![],
        },
        true,
    ))
}

async fn bind_market(src: &mut Source, job: &Job) -> Result<()> {
    let step = super::resolution(src, &job.venue);
    let data = &mut src.bundle.index;
    if data.venue != job.venue {
        let inst = contracts::instrument(job.venue.parse()?, &data.symbol).await?;
        data.venue.clone_from(&job.venue);
        data.refresh = Some(feed::FeedSpec {
            trade_volume: inst.contract_size,
            source_volume: inst.contract_size,
            price_venue: Some(job.venue.clone()),
        });
        let m = &mut src.program.profile.execution_modules.context;
        m.venue.clone_from(&job.venue);
        m.tick_size = inst.tick_size;
        m.lot_size = inst.units();
    }
    data.interval = step;
    Ok(())
}

pub(super) async fn step(
    db: &Store,
    a: &Access,
    mut src: Source,
    job: &Job,
    dir: &Path,
    now: i64,
) -> Result<bool> {
    if job.lane == Lane::Tape {
        let dir = dir.to_owned();
        let job = job.clone();
        return tokio::task::spawn_blocking(move || calculate(&src, &job, &dir)).await?;
    }
    let old = Head::read(dir, &job.key)?;
    if old.as_ref().is_some_and(|h| h.at >= job.end) {
        return Ok(true);
    }
    bind_market(&mut src, job).await?;
    let folder = dir.to_owned();
    let request = job.clone();
    let (mut state, prime, src, old) = tokio::task::spawn_blocking(move || -> Result<_> {
        let (state, prime) = resume(&src, &request, &folder, old.as_ref())?;
        Ok((state, prime, src, old))
    })
    .await??;
    let start = state.cursor.last;
    if start >= job.end {
        return Ok(true);
    }
    let cache = Cache::open(db, a)
        .await?
        .with_backfill(src.program.backfill.clone());
    let earlier = job.lane == Lane::Earlier;
    if earlier && matches!(src.program.recipe.price, Some(PriceModel::Ensemble { .. })) {
        state.market.ensembles.push(
            history_model::get(
                &src.cache,
                &cache,
                &src.bundle.index,
                &job.venue,
                job.start,
                None,
            )
            .await?,
        );
    }
    let width = src.bundle.index.interval;
    // The chart clock can consume a closed 10s interval before the next
    // five-minute calibration update. Late ticks never advance this copy.
    let day_end = (start / DAY + 1) * DAY;
    let mut end = job.end.min(day_end);
    let archived = job.venue == "gate"
        && width < 300
        && start < now - i64::from(width) * 9500
        && (end + 299) / 300 * 300 <= now;
    let (batch, evidence) =
        if archived || start % 300 == 0 && (end % 300 == 0 || start < end / 300 * 300) {
            if !archived {
                end = end / 300 * 300;
            }
            repair::collect(&cache, &src, &mut state, end, now, prime).await?
        } else {
            end = end.min((start / 300 + 1) * 300);
            ensure!(
                end - start <= 300 && end <= now && start % i64::from(width) == 0,
                "预览收盘不连续"
            );
            if prime {
                feed::Candles::Native
                    .auxiliary(
                        &src.bundle.index,
                        &src.program,
                        &mut state.market,
                        start,
                        start,
                        true,
                    )
                    .await?;
            }
            let batch = feed::gather(
                &src.bundle.index,
                &src.program,
                &mut state.market,
                start,
                end,
            )
            .await?;
            (
                batch,
                vec![Replayed {
                    start,
                    end,
                    seconds: width,
                    marks: width,
                    prints: false,
                }],
            )
        };
    if let Some(group) = &src.program.inputs
        && group.changes_bars(job.venue.parse()?)
    {
        let span = evidence.last().context("预览行情精度未记录")?;
        state.market.signal_bars = Box::pin(crate::workbench::inputs::load(
            group,
            &src.bundle.index.symbol,
            span.seconds,
            batch.start,
            span.end,
            Some((&cache, &mut vec![])),
        ))
        .await?;
    }
    let job = job.clone();
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || -> Result<_> {
        if !earlier {
            src.bundle.models(&src.program, &mut state.market, start)?;
        }
        let last = evidence.last().context("预览行情精度未记录")?;
        if prime {
            let p = &src.program;
            let m = &p.profile.execution_modules.context;
            let pipeline =
                p.recipe
                    .compile(&p.plan, m.lot_size, m.tick_size, i64::from(last.seconds))?;
            state
                .cursor
                .prime(&pipeline, &state.market.sources(), start, &mut state.recent)?;
        }
        ensure!(batch.start == start, "预览数据未覆盖起点");
        state.replay(&src.program, batch, &evidence)?;
        // Only this slice can consume the verified bars. The cursor carries
        // all indicator history needed across chunks.
        state.market.signal_bars.clear();
        ensure!(
            state.cursor.last == last.end && last.end <= job.end,
            "预览补算越过收盘边界"
        );
        let history = state.history.as_mut().context("缺少图表计算进度")?;
        for run in evidence {
            history.covered(run);
        }
        let head = persist(&dir, &job.key, &state, old.as_ref())?;
        Ok(head.at >= job.end)
    })
    .await?
}
