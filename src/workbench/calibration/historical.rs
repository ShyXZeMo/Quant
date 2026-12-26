//! Bind an existing signal graph to another venue's public history. The private
//! dataset supplies model snapshots and pre-start labels only. Public futures
//! candles can be repaired with explicit provenance. Funding, mark, spot and
//! contract precision must come from the selected market.
mod candles;
use super::{
    Compiled, Research, archive,
    dataset::{self, Bundle, Index, Market},
    feed, input_stamp,
};
use crate::{
    domain::{Bar, Instrument, fingerprint},
    jobs::Preparation,
    market::policy::{MarkClock, Playback},
    storage::Staging,
    workbench::{history::cache::Cache, replay::public_step, tape::Source},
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
    if venue != "gate" || step >= 300 {
        return None;
    }
    let cutoff = |width: i64| ((now - 9500 * width + 3599) / 3600 * 3600).min(end);
    let five = cutoff(60);
    let minute = cutoff(10);
    let plan = MarkClock {
        five_until: (five > start).then_some(five),
        minute_until: (step < 60 && minute > start.max(five)).then_some(minute),
    };
    (plan.five_until.is_some() || plan.minute_until.is_some()).then_some(plan)
}

/// Close timestamps belong to the original mark feed. Never assign
/// a five-minute close to an earlier ten-second execution window.
pub(super) async fn history_marks(
    inst: &Instrument,
    base: u32,
    start: i64,
    end: i64,
    clock: Option<MarkClock>,
) -> Result<Vec<Bar>> {
    let mut rows = Vec::new();
    let mut at = start;
    for (hi, interval) in [
        (clock.and_then(|m| m.five_until), 300),
        (clock.and_then(|m| m.minute_until), 60),
        (Some(end), base),
    ] {
        let Some(to) = hi else { continue };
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
        let chunk = feed::marks(inst, interval, from, until)
            .await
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

pub(super) fn resolve(data: &Bundle, run: &mut Research, all: bool, now: i64) -> Result<()> {
    let requested = run.sample_seconds;
    let step = public_step(&run.exchange, requested);
    let width = i64::from(step);
    if all {
        run.from = (data.index.start + width - 1) / width * width;
        run.until = run.until.min(now) / width * width;
        run.start = input_stamp(run.from)?;
        run.end = input_stamp(run.until)?;
    }
    ensure!(
        run.from >= data.index.start
            && run.until <= now
            && run.from < run.until
            && run.from % width == 0
            && run.until % width == 0,
        "请选择模型生效后且与 {} 秒公开行情对齐的完整时段，最早 {}",
        step,
        super::readable(data.index.start)
    );
    run.sample_seconds = step;
    let mut evidence = Playback::bars(run.runtime, requested, step, run.until - run.from);
    evidence.marks = mark_clock(&run.exchange, step, run.from, run.until, now);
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
        let step = i64::from(self.index.interval);
        let mut total = 0.;
        let mut funding = vec![];
        for (at, rate) in rates {
            let pos = marks
                .binary_search_by_key(&at, |b| b.ts)
                .ok()
                .context("资金费缺少对应结算标记价")?;
            total += rate * marks[pos].close;
            funding.push([at as f64, total]);
        }
        let factor = (self.index.interval / base) as usize;
        ensure!(
            factor > 0 && bars.len().is_multiple_of(factor),
            "公开行情采样不完整"
        );
        self.rows(
            "bars.bin",
            bars.chunks_exact(factor).map(|chunk| candle(chunk, base)),
        )?;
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
    let inst = Source::Public
        .instrument(&run.exchange, &run.symbol)
        .await?;
    let (start, end, step) = (run.from, run.until, run.sample_seconds);
    let lookback = i64::from(c.profile.execution_modules.allocation.lookback_secs);
    let m = &mut c.profile.execution_modules.context;
    m.venue = inst.exchange.clone();
    m.interval = step;
    m.lot_size = inst.units();
    m.tick_size = inst.tick_size;
    let clock = run.playback.and_then(|p| p.marks);
    let key = fingerprint(&(
        "public-signals-v4",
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
    let (rows, marks, rates) = tokio::try_join!(
        async {
            // Prime the shared cache before requesting overlapping indicator inputs.
            let rows = history.primary(base, step, from, start, end, p).await?;
            feed::Candles::Research(&history)
                .auxiliary(&index, c, &mut aux, start, end, true)
                .await?;
            Ok::<_, anyhow::Error>(rows)
        },
        history_marks(&inst, base, start, end, clock),
        feed::rates(&inst, start, end),
    )?;
    index.replacements = history.finish()?;
    fs::create_dir_all(folder.parent().unwrap())?;
    let stage = Staging::new(&folder)?;
    let mut out = Writer {
        path: stage.path(),
        index,
    };
    out.market(base, &rows, &marks, rates)?;
    out.inputs(&aux, &original)?;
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
}
