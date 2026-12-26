//! Workspace-local immutable sources made entirely from unsigned public
//! observations. Nothing here reads a saved model, trading account or ledger.
use super::{Request, Training};
use crate::{
    domain::{Bar, Instrument},
    learning::price::{Prices, train},
    storage::{Staging, write_json},
    workbench::{
        calibration::{
            dataset::{Bundle, Index, Market},
            feed::{self, FeedSpec},
            historical::Writer,
        },
        contracts, cross,
    },
};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

const HOUR: i64 = 3600;

struct Input {
    inst: Instrument,
    market: Market,
    bars: Vec<Bar>,
    marks: Vec<Bar>,
    rates: Vec<(i64, f64)>,
}

fn bounds(step: u32, now: i64) -> (i64, i64) {
    // Stay inside the venue's native sub-minute retention, with time for
    // publication and a lookback before the first executable reference.
    let until = (now - 120) / HOUR * HOUR;
    let duration = if step == 10 { 18 * HOUR } else { 96 * HOUR };
    (until - duration, until)
}

async fn collect(
    q: &Request,
    start: i64,
    until: i64,
    phase: &impl Fn(&str) -> Result<()>,
) -> Result<Input> {
    let (inst, peer) = tokio::try_join!(
        contracts::instrument(q.venue, &q.symbol),
        contracts::instrument(q.venue, &q.reference)
    )
    .context("合约信息不可用")?;
    let step = q.interval;
    let first = start - train::LOOKBACK;
    phase("history")?;
    let (asset, relative, spot) = tokio::try_join!(
        feed::range(&inst, 300, first, until),
        feed::range(&peer, 300, first, until),
        feed::spot(&inst, first, until)
    )
    .context("公开合约、参照或现货行情未覆盖训练区间")?;
    phase("prices")?;
    let from = start - 4 * HOUR;
    let (bars, marks, rates, minute, quoted, other) = tokio::try_join!(
        feed::range(&inst, step, from, until),
        feed::marks(&inst, step, start - i64::from(step), until),
        feed::rates(&inst, start, until),
        feed::range(&inst, 60, from, until),
        cross::spot(&inst, from, until),
        cross::spot(&peer, from, until)
    )
    .context("采样行情、标记价或资金费记录未齐")?;
    let pair = |b: &Bar| [b.ts as f64, b.close];
    let at = |(t, v): (i64, f64)| [t as f64, v];
    let market = Market {
        five: asset
            .iter()
            .map(|b| [b.ts as f64, b.open, b.high, b.low, b.close, b.volume])
            .collect(),
        main: asset.iter().map(pair).collect(),
        peer: relative.iter().map(pair).collect(),
        spot: quoted.into_iter().map(at).collect(),
        other: other.into_iter().map(at).collect(),
        asset: asset.into_iter().map(feed::quote).collect(),
        relative: relative.into_iter().map(feed::quote).collect(),
        quoted: spot.into_iter().map(feed::quote).collect(),
        minute: minute.into_iter().map(feed::quote).collect(),
        ..Default::default()
    };
    Ok(Input {
        inst,
        market,
        bars,
        marks,
        rates,
    })
}

fn publish(path: &Path, q: &Request, start: i64, until: i64, data: Input) -> Result<()> {
    let Input {
        inst,
        market: m,
        bars,
        marks,
        rates,
    } = data;
    let (model, samples, calibration) = train::fit(
        &Prices {
            asset: &m.asset,
            minute: &m.minute,
            reference: &m.relative,
            spot: &m.quoted,
        },
        start,
    )?;
    let stage = Staging::new(path)?;
    let mut writer = Writer {
        path: stage.path(),
        index: Index {
            version: 1,
            venue: inst.exchange.clone(),
            symbol: inst.symbol.clone(),
            interval: q.interval,
            start,
            until,
            reference: Some(q.reference.clone()),
            models: vec![start],
            fallback_interval: None,
            mark_interval: None,
            replacements: Vec::new(),
            refresh: Some(FeedSpec {
                trade_volume: inst.contract_size,
                source_volume: inst.contract_size,
                price_venue: Some(inst.exchange.clone()),
            }),
            files: Default::default(),
        },
    };
    let name = format!("price/{start}.json");
    fs::create_dir(stage.path().join("price"))?;
    writer.bytes(&name, &serde_json::to_vec(&model)?)?;
    writer.market(q.interval, &bars, &marks, rates)?;
    writer.observations(&m)?;
    write_json(&stage.path().join("market.json"), &writer.index)?;
    write_json(&stage.path().join("instrument.json"), &inst)?;
    let hash = writer.index.files[&name].clone();
    let training = Training {
        version: train::VERSION.to_owned(),
        prepared: chrono::Utc::now().timestamp(),
        model: hash[..12].to_owned(),
        from: start - train::LOOKBACK,
        cut: start,
        samples,
        calibration,
    };
    write_json(&stage.path().join("training.json"), &training)?;
    let data = Bundle::market(stage.path())?;
    for (name, expected) in &data.index.files {
        let bytes = data.file(name, 32 * 1024 * 1024)?;
        ensure!(
            !bytes.is_empty() || matches!(name.as_str(), "trades.bin" | "funding.bin"),
            "样本文件为空"
        );
        ensure!(expected.len() == 64, "数据源指纹无效");
    }
    stage.publish(path)
}

pub(super) async fn run(
    path: &Path,
    q: &Request,
    phase: impl Fn(&str) -> Result<()>,
) -> Result<()> {
    if path.try_exists()? {
        let bundle = Bundle::market(path)?;
        ensure!(
            bundle.index.venue == q.venue.id()
                && bundle.index.symbol == q.symbol
                && bundle.index.interval == q.interval
                && bundle.index.reference.as_ref() == Some(&q.reference)
                && path.join("training.json").is_file(),
            "现有数据源标识冲突"
        );
        return Ok(());
    }
    phase("contract")?;
    let (start, until) = bounds(q.interval, chrono::Utc::now().timestamp());
    let data = collect(q, start, until, &phase).await?;
    phase("training")?;
    let path = path.to_owned();
    let request = q.clone();
    tokio::task::spawn_blocking(move || publish(&path, &request, start, until, data)).await?
}
