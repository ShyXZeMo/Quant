//! An ordinary graph can consume the same raw market archive without
//! importing forecasts, fitted models or decisions from another strategy.
use super::{Research, archive, dataset::Bundle, home, resample};
use crate::{
    backtest::calibrated,
    config::{JOB_FORMAT, Job},
    domain::{Bar, Instrument, decode, fingerprint, valid_id},
    jobs::Preparation,
    market::{
        CrossClose,
        policy::{Ordered, SAMPLES},
    },
    storage::Store,
    strategy::{Plan, layers::Market},
    workbench::replay::{HISTORY_CAPITAL, Request, input_stamp},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn open(dir: &Path, id: &str) -> Result<(Bundle, Instrument)> {
    let library = home::open(dir)?;
    ensure!(
        valid_id(id) && library.datasets.iter().any(|k| k == id),
        "本工作区未启用该逐笔归档"
    );
    let data = Bundle::market(&dir.join("datasets").join(id))?;
    let spec = data.path.join("instrument.json");
    let inst: Instrument = if spec.try_exists()? {
        decode(&home::read(&spec, 16384)?)?
    } else {
        // Older archives stored the contract increments in their catalogue.
        // Require an unambiguous grid; never substitute example contract data.
        let mut grid = None;
        for key in library.profiles {
            let Ok(p) = home::load_profile(&dir.join("profiles"), &key) else {
                continue;
            };
            let binding = &p["projection"];
            if binding["dataset"] != id {
                continue;
            }
            let market: Market = serde_json::from_value(binding["context"].clone())?;
            let candidate = market.instrument();
            ensure!(
                grid.get_or_insert_with(|| candidate.clone()) == &candidate,
                "逐笔归档有多个合约精度，请在归档内提供 instrument.json"
            );
        }
        grid.context("逐笔归档缺少合约精度，请提供 instrument.json")?
    };
    inst.validate()?;
    ensure!(
        inst.exchange == data.index.venue && inst.symbol == data.index.symbol,
        "归档合约与行情不一致"
    );
    Ok((data, inst))
}

fn key(data: &Bundle, id: &str, inst: &Instrument) -> Result<String> {
    Ok(format!("ticks-{id}-{}", fingerprint(&(&data.hash, inst))?))
}

pub(crate) fn resolve(
    db: &Store,
    ws: &str,
    profile: Value,
    mut request: Request,
    until: i64,
) -> Result<Research> {
    let id = request.trade_archive.take().context("缺少逐笔归档标识")?;
    let (data, inst) = open(&home::root(db, ws)?, &id)?;
    let i = &data.index;
    ensure!(
        request.exchange.as_ref().is_none_or(|v| v == &i.venue)
            && request.symbol == i.symbol
            && request.signal_source.is_none()
            && !request.rolling_snapshot,
        "逐笔归档的合约或平台不一致，固定归档不支持滚动更新"
    );
    let step = request.sample_seconds.unwrap_or(i.interval);
    ensure!(SAMPLES.contains(&step), "不支持该行情周期");
    let width = i64::from(step.max(i.interval));
    let (from, until) = if request.all_history {
        (i.start, until.min(i.until) / width * width)
    } else {
        (super::super::replay::parse(&request.start)?, until)
    };
    ensure!(
        from >= i.start && until <= i.until && from < until,
        "请选择本机逐笔归档覆盖的区间"
    );
    let mut settings = request.research_settings.unwrap_or_default();
    settings.initial_usdt.get_or_insert(HISTORY_CAPITAL);
    let mut run = Research {
        market_sources: None,
        data_sources: None,
        aggregate_exchanges: Default::default(),
        source: key(&data, &id, &inst)?,
        exchange: i.venue.clone(),
        symbol: request.symbol,
        profile,
        revision: request.revision,
        start: input_stamp(from)?,
        end: input_stamp(until)?,
        research_settings: settings,
        sample_seconds: step,
        runtime: request.runtime,
        playback: None,
        signal_source: None,
        signal_version: None,
        evaluation_ms: None,
        rolling_snapshot: false,
        from,
        until,
    };
    let (plan, _) = run.compile()?;
    ensure!(
        plan.strategy.references.is_empty(),
        "行情归档没有策略所需的额外联动合约"
    );
    resample::describe(&data, None, &mut run)?;
    if run
        .playback
        .is_some_and(|p| p.covered_windows < p.total_windows)
    {
        plan.validate_interval(step.max(i.interval))?;
    }
    Ok(run)
}

fn cross(data: &Bundle, plan: &Plan, from: i64, until: i64) -> Result<Vec<CrossClose>> {
    let Some((symbol, basis)) = plan.strategy.cross_market() else {
        return Ok(vec![]);
    };
    ensure!(
        data.index.reference.as_deref() == Some(symbol),
        "逐笔归档缺少该策略需要的参照合约"
    );
    let peer = data.rows::<2>("reference_perp.bin", 300)?;
    let prices = if basis {
        Some([
            data.rows::<2>("primary_spot.bin", 3600)?,
            data.rows::<2>("reference_spot.bin", 3600)?,
        ])
    } else {
        None
    };
    let mut rows = vec![];
    for [at, reference] in peer {
        let ts = at as i64;
        if ts <= from || ts > until {
            continue;
        }
        let spot = if let Some([a, b]) = &prices
            && ts % 3600 == 0
        {
            let get = |v: &[[f64; 2]]| {
                v.binary_search_by_key(&ts, |r| r[0] as i64)
                    .ok()
                    .map(|n| v[n][1])
                    .context("缺少同步现货价格")
            };
            Some([get(a)?, get(b)?])
        } else {
            None
        };
        rows.push(CrossClose {
            ts,
            reference,
            spot,
        });
    }
    Ok(rows)
}

pub(crate) fn prepare(
    db: &Store,
    ws: &str,
    run: &Research,
    progress: &Preparation,
    basis: Option<crate::backtest::Basis>,
) -> Result<Job> {
    let dir = home::root(db, ws)?;
    let id = run.trade_archive().context("缺少归档标识")?;
    let (data, instrument) = open(&dir, id)?;
    ensure!(
        key(&data, id, &instrument)? == run.source,
        "排队后行情或合约精度发生变化"
    );
    let (plan, simulation) = run.compile()?;
    let step = run.sample_seconds;
    let data = resample::retime(data, &dir, step, progress)?;
    let clock = Ordered {
        runtime: run.playback.context("缺少归档回放参数")?.runtime,
        until: run.until,
    };
    let from = (run.from / 300 * 300).max(data.index.start);
    let mut warmup = vec![];
    if step < 300
        && from % 300 == 0
        && plan.strategy.period_secs.is_multiple_of(300)
        && plan.periods.iter().all(|p| p.is_multiple_of(300))
        && plan.strategy.events.is_none()
    {
        let rows = data.rows::<6>("source_300.bin", 300)?;
        let mut to = from;
        for [ts, open, high, low, close, volume] in rows
            .into_iter()
            .rev()
            .skip_while(|r| r[0] > from as f64)
            .take(10000)
        {
            if ts as i64 != to {
                break;
            }
            warmup.push(Bar {
                ts: to,
                open,
                high,
                low,
                close,
                volume,
                ..Default::default()
            });
            to -= 300;
        }
        warmup.reverse();
    }
    let linked = cross(&data, &plan, from, run.until)?;
    let mut job = Job {
        format: JOB_FORMAT.into(),
        instrument,
        strategy: plan.strategy,
        simulation,
        basis,
        data: serde_json::from_value(
            json!({"version":format!("{} / {}s / {}",run.exchange,step,&data.hash[..12]),
            "interval_secs":step,"trade_from":run.from,"ordered":clock}),
        )?,
    };
    job.data.warmup_5m = warmup;
    job.data.cross = linked;
    let root = super::super::calibrated::root(db, ws);
    archive::store_tape(&data, &root, b"[]".to_vec(), |digest, path| {
        job.data.archive = Some(digest.to_owned());
        job.compile()?;
        if let Some(path) = path {
            let tape = calibrated::prices(path, digest, &job, || Ok(()))?;
            tape.bars.save_index(&path.join("bars.index"), digest)?;
        }
        Ok(())
    })?;
    progress.add(((run.until - run.from) / i64::from(step)) as u64, 0);
    Ok(job)
}
