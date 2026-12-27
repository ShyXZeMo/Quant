//! The confirmed archive and the live cursor are inputs only. Output is
//! confined to the chart directory apart from reusable public model fits.
use super::super::{Signals, Stamp, State, directions::History, feed, persist, repair};
use super::{
    Access, DAY, Head, Job, Lane, Path, Replayed, Result, Source, Store, archive, decode, ensure,
    home,
};
use crate::{
    jobs::Preparation,
    learning::{PriceModel, price::Ensemble, runner::Cursor},
    workbench::calibration::history_model,
    workbench::{contracts, history::cache::Cache},
};
use anyhow::Context;

async fn price(src: &Source, cache: &Cache, job: &Job, dir: &Path) -> Result<Ensemble> {
    // Older chart checkpoints have a private fit. Continue them with the
    // same weights, but never import from their directory into a report.
    let path = dir.join("earlier.json");
    if path.try_exists()? {
        return history_model::read(&path, job.start);
    }
    history_model::get(
        &src.cache,
        cache,
        &src.bundle.index,
        &job.venue,
        job.start,
        None,
    )
    .await
}

fn resume(src: &Source, job: &Job, dir: &Path, prev: Option<&Head>) -> Result<(State, bool)> {
    if job.lane == Lane::Tail {
        let main = src.cache.join(&job.key);
        let stamp: Stamp = decode(&home::read(&main.join("status.json"), 65536)?)?;
        ensure!(
            stamp.source.start == src.bundle.index.start
                && stamp.source.until == job.start
                && stamp.source.inputs == src.program.profile.execution_modules.calibrated.inputs,
            "预览版本与策略不一致"
        );
        let live = Head::read(&main, &job.key)?;
        if prev.is_none_or(|old| live.as_ref().is_some_and(|h| h.at > old.at)) {
            let mut state = State::load(&main, &stamp, live.as_ref())?;
            state.history = History::new(state.cursor.last);
            state.gaps.clear();
            return Ok((state, false));
        }
    }
    if let Some(head) = prev {
        return Ok((State::restore(dir, head, job.start)?, false));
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
            history: History::new(job.start),
            recent: Signals::default(),
            gaps: vec![],
        },
        true,
    ))
}

async fn bind_market(src: &mut Source, job: &Job) -> Result<()> {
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
    data.interval = super::chart_step(&job.venue, data.interval);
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
    if job.lane == Lane::Base {
        // Only saved configurations are eligible. Never publish a draft,
        // substitute another dataset or construct a backtest/task.
        return tokio::task::spawn_blocking(move || {
            archive::build(
                &src.bundle,
                &mut src.program,
                &src.cache,
                &src.signals,
                &Preparation::default(),
            )?;
            Ok(true)
        })
        .await?;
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
    let cache = Cache::open(db, a).await?;
    let earlier = job.lane == Lane::Earlier;
    if earlier && matches!(src.program.recipe.price, Some(PriceModel::Ensemble { .. })) {
        state
            .market
            .ensembles
            .push(price(&src, &cache, job, dir).await?);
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
                .prime(&pipeline, &state.market.five, start, &mut state.recent)?;
        }
        ensure!(batch.start == start, "预览数据未覆盖起点");
        state.replay(&src.program, batch, &evidence)?;
        ensure!(
            state.cursor.last == last.end && last.end <= job.end,
            "预览补算越过收盘边界"
        );
        for run in evidence {
            state.history.covered(run);
        }
        let head = persist(&dir, &job.key, &state, old.as_ref())?;
        Ok(head.at >= job.end)
    })
    .await?
}
