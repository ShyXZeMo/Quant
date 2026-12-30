//! Bind an existing signal graph to another venue's public history. The private
//! dataset supplies model snapshots and pre-start labels only. Public futures and spot
//! candles can be repaired with explicit provenance. Funding, mark and
//! contract precision must come from the selected market.
mod candles;
pub(super) mod funding;
use super::{
    Compiled, Research, archive,
    dataset::{self, Bundle, Index, Market},
    feed, history_model, input_stamp,
};
use crate::{
    domain::{Bar, Instrument, fingerprint},
    jobs::Preparation,
    learning::{PriceModel, price::train},
    market::policy::{MarkClock, Playback},
    storage::Staging,
    workbench::{
        history::cache::Cache, quotes::historical_page, replay::public_step, tape::Source,
    },
};
use anyhow::{Context, Result, ensure};
pub(super) use candles::History;
use std::{fs, path::Path};

// Gate retains the latest 10,000 candles at each resolution. Leave a
// publication/queue margin and align transitions to both native grids.
pub(super) fn mark_clock(
    venue: &str,
    step: u32,
    start: i64,
    end: i64,
    now: i64,
) -> Option<MarkClock> {
    if venue != "gate" {
        return None;
    }
    // Transition only at a close on BOTH grids. The first row of a new
    // segment is the first price available after the preceding boundary.
    let cutoff = |width: i64, grid: i64| ((now - 9500 * width + grid - 1) / grid * grid).min(end);
    MarkClock {
        older: [
            Some(cutoff(3600, 14400)),
            Some(cutoff(1800, 3600)),
            Some(cutoff(900, 3600)),
            Some(cutoff(300, 3600)),
        ],
        five_until: (step < 300).then(|| cutoff(60, 3600)),
        minute_until: (step < 60).then(|| cutoff(10, 3600)),
    }
    .clipped(start, end)
}

/// Close timestamps belong to the original mark feed. Never assign
/// a five-minute close to an earlier ten-second execution window.
pub(super) async fn history_marks(
    cache: &Cache,
    inst: &Instrument,
    base: u32,
    start: i64,
    end: i64,
    clock: Option<MarkClock>,
) -> Result<Vec<Bar>> {
    let mut rows = Vec::new();
    let mut at = start;
    for (to, interval) in clock
        .into_iter()
        .flat_map(MarkClock::periods)
        .chain([(end, base)])
    {
        if at >= end {
            break;
        }
        let width = i64::from(interval);
        let from = at / width * width - if rows.is_empty() { width } else { 0 };
        let until = to / width * width;
        ensure!(
            to <= end && from < until && (rows.is_empty() || from == at),
            "历史标记价分段错位"
        );
        let chunk = if inst.exchange == "gate" {
            cache.gate_marks(inst, interval, from, until).await
        } else {
            historical_page(|| feed::marks(inst, interval, from, until)).await
        }
        .with_context(|| {
            format!(
                "{} {} 的 {} 秒历史标记价未覆盖所选区间",
                inst.exchange, inst.symbol, interval
            )
        })?;
        rows.extend(chunk);
        at = to;
    }
    ensure!(
        rows.first().is_some_and(|b| b.ts <= start) && rows.windows(2).all(|p| p[0].ts < p[1].ts),
        "标记价覆盖区间不完整"
    );
    Ok(rows)
}

pub(super) fn floor(venue: &str, now: i64) -> i64 {
    // Before this point even the longest mark series supported by this
    // replay cannot confirm an opening price or an exact funding settlement.
    let first = Source::Public.range(now).0;
    if venue == "gate" {
        let width = i64::from(MarkClock::OLDER[0]);
        first.max((now.div_euclid(width) - 9498) * width)
    } else {
        first
    }
}

/// Determine common listing and warm-up bounds without fetching a tape.
/// An imported snapshot has no reproducible past; its bound stays exact.
pub(super) async fn earliest(data: &Bundle, c: &Compiled, venue: &str, now: i64) -> Result<i64> {
    let index = &data.index;
    let platform = venue.parse()?;
    // Model snapshots stay immutable. A public replay may need a later
    // starting date when the selected signal markets have less history.
    let price = if let Some(group) = &c.inputs
        && group.changes_bars(platform)
    {
        Some(
            crate::workbench::inputs::earliest(
                group,
                platform,
                &index.symbol,
                true,
                Source::Public.range(now).0,
            )
            .await?,
        )
    } else {
        None
    };
    let mut required = price;
    if let Some(group) = &c.inputs
        && let Some(delay) = c.plan.library.interest_delays().max()
    {
        let (_, at) = crate::workbench::interest::earliest(group, &index.symbol, now).await?;
        let first = at + i64::from(delay) - 300;
        required = Some(required.unwrap_or(first).max(first));
    }
    let warm = i64::try_from(c.plan.strategy.warmup.max(c.plan.strategy.clean_warmup))? + 64;
    let preload = (warm * i64::from(c.plan.strategy.period_secs) / 300).max(600) + 24;
    let required = required.map_or(0, |t| (t + 299) / 300 * 300 + preload * 300);
    if !history_model::eligible(data) {
        return Ok(index.start.max(required));
    }
    let listed = |symbol| crate::workbench::contracts::listed_at(platform, symbol, true);
    let reference = index.reference.as_deref().context("缺少历史参照合约")?;
    let (a, b) = tokio::try_join!(listed(&index.symbol), listed(reference))?;
    let first = a
        .into_iter()
        .chain(b)
        .fold(Source::Public.range(now).0, i64::max);
    let mut lower = floor(venue, now)
        .max(first + preload * 300 + 300)
        .max(required);
    if matches!(c.recipe.price, Some(PriceModel::Ensemble { .. })) {
        let trained = history_model::week(first + train::LOOKBACK + history_model::WEEK - 1);
        lower = lower.max(trained.min(index.start));
    }
    Ok(lower)
}

pub(super) fn resolve(
    data: &Bundle,
    c: &Compiled,
    run: &mut Research,
    all: bool,
    now: i64,
) -> Result<()> {
    let requested = run.sample_seconds;
    let step = public_step(&run.exchange, requested);
    let width = i64::from(step);
    let eligible = history_model::eligible(data);
    let first = if eligible {
        floor(&run.exchange, now)
    } else {
        data.index.start
    };
    if all {
        run.from = (run.from.max(first) + width - 1) / width * width;
        run.until = run.until.min(now) / width * width;
        run.start = input_stamp(run.from)?;
        run.end = input_stamp(run.until)?;
    }
    ensure!(
        run.from >= first,
        "{}，最早可选 {}",
        if eligible {
            "所选时间超出可核验的公开行情"
        } else {
            "此快照只能从原模型生效时开始回测"
        },
        super::readable(first)
    );
    ensure!(
        run.until <= now && run.from < run.until && run.from % width == 0 && run.until % width == 0,
        "请选择与 {} 秒公开行情对齐的完整已收盘时段",
        step
    );
    run.sample_seconds = step;
    let mut evidence = Playback::bars(run.runtime, requested, step, run.until - run.from);
    evidence.marks = mark_clock(&run.exchange, step, run.from, run.until, now);
    if run.from < data.index.start && matches!(c.recipe.price, Some(PriceModel::Ensemble { .. })) {
        evidence.historical_fit_until = Some(run.until.min(data.index.start));
    }
    run.playback = Some(evidence);
    run.source = format!("derived-{}", data.hash);
    Ok(())
}

/// A leading no-trade interval cannot move the next observable open back
/// to the left edge of a coarser candle. An entirely empty group uses the
/// end timestamp, which the signal engine and both matchers treat as empty.
fn candle(group: &[Bar], base: u32) -> [f64; 7] {
    let (last, history) = group.split_last().expect("nonempty candle group");
    let b = crate::workbench::tape::combine_tail(history, *last);
    let first = group
        .iter()
        .find(|v| v.liquidity_lots != Some(0) || v.volume != 0.)
        .map_or(b.ts, |v| v.ts - i64::from(base));
    [
        b.ts as f64,
        b.close,
        first as f64,
        b.open,
        b.high,
        b.low,
        b.volume,
    ]
}

fn candles(bars: &[Bar], base: u32, step: u32) -> Result<impl Iterator<Item = [f64; 7]> + '_> {
    ensure!(
        base > 0 && step >= base && step.is_multiple_of(base),
        "公开行情采样周期不匹配"
    );
    let factor = (step / base) as usize;
    ensure!(bars.len().is_multiple_of(factor), "公开行情采样不完整");
    Ok(bars
        .chunks_exact(factor)
        .map(move |chunk| candle(chunk, base)))
}

pub(super) struct Writer<'a> {
    pub path: &'a Path,
    pub index: Index,
}

impl Writer<'_> {
    pub(super) fn bytes(&mut self, name: &str, raw: &[u8]) -> Result<()> {
        fs::write(self.path.join(name), raw)?;
        self.index.files.insert(name.into(), dataset::hash(raw));
        Ok(())
    }
    fn rows<const N: usize>(
        &mut self,
        name: &str,
        rows: impl IntoIterator<Item = [f64; N]>,
    ) -> Result<()> {
        let bytes = rows
            .into_iter()
            .flatten()
            .flat_map(f64::to_le_bytes)
            .collect::<Vec<_>>();
        self.bytes(name, &bytes)
    }
    pub(super) fn observations(&mut self, m: &Market) -> Result<()> {
        self.rows("source_300.bin", m.five.iter().copied())?;
        if !m.interest.is_empty() {
            self.rows(
                "interest_300.bin",
                m.interest
                    .iter()
                    .map(|r| [r.ts as f64, r.value, r.visible() as f64]),
            )?;
        }
        for (file, rows) in [
            ("primary_perp.bin", &m.main),
            ("reference_perp.bin", &m.peer),
            ("primary_spot.bin", &m.spot),
            ("reference_spot.bin", &m.other),
        ] {
            if !rows.is_empty() {
                self.rows(file, rows.iter().copied())?;
            }
        }
        for (file, rows) in [
            ("primary_300.bin", &m.asset),
            ("primary_60.bin", &m.minute),
            ("reference_300.bin", &m.relative),
            ("spot_300.bin", &m.quoted),
        ] {
            if !rows.is_empty() {
                self.rows(file, rows.iter().copied())?;
            }
        }
        Ok(())
    }
    fn inputs(&mut self, m: &Market, source: &Bundle) -> Result<()> {
        self.observations(m)?;
        let mut files = Vec::new();
        if !self.index.models.is_empty() {
            fs::create_dir_all(self.path.join("price"))?;
            files.extend(
                self.index
                    .models
                    .iter()
                    .map(|date| format!("price/{date}.json")),
            );
        }
        if source.index.files.contains_key("outcomes.bin") {
            files.push("outcomes.bin".into());
        }
        for name in files {
            archive::link(&source.path.join(&name), &self.path.join(&name))?;
            self.index
                .files
                .insert(name.clone(), source.index.files[&name].clone());
        }
        Ok(())
    }
    pub(super) fn market(
        &mut self,
        base: u32,
        bars: &[Bar],
        marks: &[Bar],
        rates: Vec<(i64, f64)>,
    ) -> Result<()> {
        self.rows("bars.bin", candles(bars, base, self.index.interval)?)?;
        self.settlements(marks, rates)
    }

    fn settlements(&mut self, marks: &[Bar], rates: Vec<(i64, f64)>) -> Result<()> {
        let step = i64::from(self.index.interval);
        let mut total = 0.;
        let mut funding = vec![];
        for (at, amount) in funding::amounts(marks, rates, self.index.venue == "gate")? {
            total += amount;
            funding.push([at as f64, total]);
        }
        self.rows("marks.bin", marks.iter().map(|b| [b.ts as f64, b.close]))?;
        self.rows("funding.bin", funding)?;
        self.bytes("trades.bin", &[])?;
        self.bytes(
            "coverage.bin",
            &vec![0; ((self.index.until - self.index.start) / step) as usize],
        )?;
        Ok(())
    }
}

pub(super) async fn download(
    run: &Research,
    local: &Path,
    original: Bundle,
    c: &mut Compiled,
    p: &Preparation,
    cache: &Cache,
) -> Result<Bundle> {
    let historical_fit = run.playback.and_then(|v| v.historical_fit_until);
    if run.from < original.index.start {
        ensure!(
            history_model::eligible(&original),
            "历史模型训练来源已更改，请重新选择数据源"
        );
        let priced = matches!(c.recipe.price, Some(PriceModel::Ensemble { .. }));
        ensure!(
            historical_fit == priced.then_some(run.until.min(original.index.start)),
            "历史训练区间不匹配"
        );
    } else {
        ensure!(historical_fit.is_none(), "历史训练区间不匹配");
    }
    c.select_inputs(run)?;
    let inst = historical_page(|| Source::Public.instrument(&run.exchange, &run.symbol)).await?;
    let (start, end, step) = (run.from, run.until, run.sample_seconds);
    let lookback = i64::from(c.profile.execution_modules.allocation.lookback_secs);
    let m = &mut c.profile.execution_modules.context;
    m.venue = inst.exchange.clone();
    m.interval = step;
    m.lot_size = inst.units();
    m.tick_size = inst.tick_size;
    let clock = run.playback.and_then(|p| p.marks);
    let key = fingerprint(&(
        "public-signals-v7",
        run.profile.get("backfill_exchanges"),
        historical_fit,
        clock,
        &original.hash,
        &inst,
        start,
        end,
        step,
        lookback,
        &c.recipe,
        c.plan.strategy.warmup,
        c.plan.strategy.clean_warmup,
        c.plan.strategy.period_secs,
    ))?;
    let key = if c.inputs.is_some() || run.market_sources.is_some() {
        fingerprint(&("projection-inputs-v1", key, &c.inputs, &run.market_sources))?
    } else {
        key
    };
    let key = crate::workbench::history::public_key(key, &inst.exchange, step, start, end)?;
    let folder = local.join("cache").join("public").join(key);
    let width = i64::from(step);
    let count = ((end - start) / width) as u64;
    if folder.try_exists()? {
        p.add(count, 0);
        return Bundle::open(&folder, c);
    }
    let mut index = original.index.clone();
    index.venue = inst.exchange.clone();
    index.interval = step;
    index.fallback_interval = None;
    index.mark_interval = clock.map(MarkClock::widest);
    index.start = start;
    index.until = end;
    index.models.retain(|date| *date <= end);
    index.files.clear();
    index.refresh = Some(feed::FeedSpec {
        trade_volume: inst.contract_size,
        source_volume: inst.contract_size,
        price_venue: Some(inst.exchange.clone()),
    });
    let mut aux = Market::default();
    let base = if step == 30 { 10 } else { step };
    let from = start - ((lookback + width - 1) / width + 1) * width;
    let history = History::new(cache, &inst);
    fs::create_dir_all(folder.parent().unwrap())?;
    let stage = Staging::new(&folder)?;
    let path = stage.path().join("bars.bin");
    p.phase("loading");
    let (bars_hash, marks, rates) = tokio::try_join!(
        async {
            // Prime the shared cache before requesting overlapping indicator inputs.
            let digest = history.primary(&path, &index, base, from, p).await?;
            p.activity("准备指标与参照行情", 0, 0);
            feed::Candles::Research(&history)
                .auxiliary(&index, c, &mut aux, start, end, true)
                .await?;
            p.activity("核对标记价与资金费", 0, 0);
            Ok::<_, anyhow::Error>(digest)
        },
        history_marks(cache, &inst, base, start, end, clock),
        historical_page(|| Box::pin(funding::history(&inst, start, end))),
    )?;
    index.replacements.clear();
    index.files.insert("bars.bin".into(), bars_hash);
    let mut out = Writer {
        path: stage.path(),
        index,
    };
    out.settlements(&marks, rates)?;
    if let Some(group) = &c.inputs
        && group.changes_bars(inst.exchange.parse()?)
    {
        // Keep the execution tape immutable. Formula observations are a
        // separate digest in the derived public bundle.
        let mut changes = vec![];
        let signals = Box::pin(crate::workbench::inputs::load(
            group,
            &inst.symbol,
            step,
            start,
            end,
            Some((cache, &mut changes)),
        ))
        .await?;
        history.record(changes)?;
        out.rows(
            "signal_bars.bin",
            signals
                .iter()
                .map(|b| [b.ts as f64, b.open, b.high, b.low, b.close, b.volume]),
        )?;
    }
    out.inputs(&aux, &original)?;
    if let Some(until) = historical_fit {
        fs::create_dir_all(out.path.join("price"))?;
        let mut earlier = Vec::new();
        let root = local.join("cache");
        let cuts: Vec<_> = history_model::cuts(start, until, original.index.start).collect();
        let count = cuts.len() as u64;
        for cut in cuts {
            p.activity("准备历史价格模型", earlier.len() as u64, count);
            let model = history_model::get(
                &root,
                cache,
                &out.index,
                &inst.exchange,
                cut,
                Some(&history),
            )
            .await
            .with_context(|| {
                format!(
                    "无法用 {} 及以前的公开行情训练历史模型",
                    super::readable(cut)
                )
            })?;
            out.bytes(&format!("price/{cut}.json"), &serde_json::to_vec(&model)?)?;
            earlier.push(cut);
        }
        earlier.append(&mut out.index.models);
        out.index.models = earlier;
    }
    out.index.replacements = history.finish()?;
    p.activity("校验历史数据", 0, 0);
    fs::write(
        stage.path().join("market.json"),
        serde_json::to_vec(&out.index)?,
    )?;
    Bundle::open(stage.path(), c)?;
    if let Err(e) = stage.publish(&folder)
        && !folder.try_exists()?
    {
        return Err(e);
    }
    Bundle::open(&folder, c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coarser_history_never_backdates_the_first_observable_price() {
        let empty = |ts| Bar {
            ts,
            open: 110.,
            high: 110.,
            low: 110.,
            close: 110.,
            volume: 0.,
            liquidity_lots: Some(0),
            ..Default::default()
        };
        let mut group = [empty(10), empty(20), empty(30)];
        assert_eq!(candle(&group, 10), [30., 110., 30., 110., 110., 110., 0.]);
        group[2] = Bar {
            ts: 30,
            open: 96.,
            high: 99.,
            low: 95.,
            close: 98.,
            volume: 7.,
            ..Default::default()
        };
        assert_eq!(candle(&group, 10), [30., 98., 20., 96., 99., 95., 7.]);
        assert_eq!(candle(&group[2..], 10)[2], 20.);
    }

    #[test]
    fn historical_mark_grids_are_frozen_and_ordered() {
        let now = 1_770_000_000;
        let start = now - 7 * 86400;
        let plan = mark_clock("gate", 10, start, now, now).unwrap();
        let (slow, medium) = (plan.five_until.unwrap(), plan.minute_until.unwrap());
        assert!(slow > start && medium > slow && medium < now);
        assert_eq!((slow % 300, medium % 60), (0, 0));
        assert!(now - medium < 9800 * 10 && now - slow < 9800 * 60);
        assert_eq!(plan.widest(), 300);
        assert!(mark_clock("gate", 10, now - 86400, now, now).is_none());
        assert!(mark_clock("gate", 60, now - 86400, now, now).is_none());
        assert!(mark_clock("okx", 60, start, now, now).is_none());
        let old = mark_clock("gate", 10, start, start + 3600, now).unwrap();
        assert_eq!(old.five_until, Some(start + 3600));
        assert_eq!(old.minute_until, None);
    }

    #[test]
    fn archived_marks_preserve_close_times_through_each_retention_boundary() {
        let now = 1_790_000_010;
        let first = floor("gate", now);
        let plan = mark_clock("gate", 10, first, now, now).unwrap();
        let mut previous = first;
        let mut prior_width = 14400;
        for (until, width) in plan.periods() {
            assert!(until > previous && width <= prior_width);
            assert_eq!(previous % i64::from(width), 0);
            assert_eq!(until % i64::from(width), 0);
            assert!(now - previous < 9850 * i64::from(width));
            previous = until;
            prior_width = width;
        }
        assert_eq!(plan.widest(), 14400);
        assert_eq!(plan.clipped(now - 45 * 86400, now).unwrap().widest(), 900);
        assert_eq!(plan.clipped(now - 15 * 86400, now).unwrap().widest(), 300);
        assert!(plan.clipped(now - 3600, now).is_none());
        assert!(mark_clock("gate", 300, now - 7 * 86400, now, now).is_none());
        let old: MarkClock =
            serde_json::from_str(r#"{"five_until":null,"minute_until":1234}"#).unwrap();
        assert_eq!(old.widest(), 60);
        assert!(!serde_json::to_string(&old).unwrap().contains("older"));
    }
}
