//! One workspace cache and one provenance log for a public historical replay.
//! Mark prices, funding and account feeds never enter this path.
use super::Index;
use crate::{
    domain::{Bar, Instrument},
    market::archive::Replacement,
    workbench::{
        contracts,
        history::cache::{self, Cache},
    },
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
    sync::Mutex,
};

pub(crate) struct History<'a> {
    pub(in crate::workbench::calibration) cache: &'a Cache,
    main: &'a Instrument,
    replacements: Mutex<Vec<Replacement>>,
}

impl<'a> History<'a> {
    pub(super) fn new(cache: &'a Cache, main: &'a Instrument) -> Self {
        Self {
            cache,
            main,
            replacements: Mutex::default(),
        }
    }

    pub(in crate::workbench::calibration) fn fork(&self) -> History<'_> {
        History::new(self.cache, self.main)
    }

    pub(in crate::workbench::calibration) fn record(
        &self,
        changes: Vec<Replacement>,
    ) -> Result<()> {
        self.replacements
            .lock()
            .ok()
            .context("历史补源记录不可用")?
            .extend(changes);
        Ok(())
    }

    pub(crate) async fn hourly(
        &self,
        inst: &Instrument,
        from: i64,
        to: i64,
    ) -> Result<std::collections::BTreeMap<i64, f64>> {
        let mut changes = vec![];
        let rows = crate::workbench::cross::research_spot(self.cache, inst, from, to, &mut changes)
            .await?;
        self.record(changes)?;
        Ok(rows)
    }

    pub(crate) async fn spot(&self, inst: &Instrument, mut from: i64, to: i64) -> Result<Vec<Bar>> {
        let mut changes = vec![];
        let mut rows = vec![];
        while from < to {
            let end = (from + 30 * 86400).min(to);
            rows.extend(self.cache.spot_bars(inst, from, end, &mut changes).await?);
            from = end;
        }
        self.record(changes)?;
        Ok(rows)
    }

    pub(crate) async fn bars(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
    ) -> Result<Vec<Bar>> {
        self.load(inst, step, from, to, |_, _| {}).await
    }

    /// Keep the primary series on disk. A multi-year ten-second tape
    /// must not require a second in-memory copy for hashing or resampling.
    pub(super) async fn primary(
        &self,
        path: &Path,
        index: &Index,
        base: u32,
        from: i64,
        progress: &crate::jobs::Preparation,
    ) -> Result<String> {
        let step = index.interval;
        let factor = u64::from(step / base);
        let mut writer = BufWriter::new(File::create_new(path)?);
        let mut end = index.until;
        let block = if base < 60 { 86400 } else { 7 * 86400 };
        // The chart cache is keyed by the public feed's volume units.
        // Its decisions, model state and ordered matching never enter a tape.
        let recorded = (self.main.exchange == "gate" && base == 10)
            .then(|| super::feed::contract(&self.main.symbol, "gate", self.main.contract_size))
            .transpose()?;
        // Read the newest block first. Fixed-size records let us write
        // directly at their final offset without reversing signal time,
        // duplicating the tape or holding the whole history in memory.
        let width = i64::from(step);
        const ROW_SIZE: u64 = 7 * 8;
        while end > from {
            let floor = if end > index.start { index.start } else { from };
            let begin = ((end - 1) / block * block).max(floor);
            let mut at = begin;
            let offset = |ts: i64| ((ts - from) / width) as u64 * ROW_SIZE;
            writer.seek(SeekFrom::Start(offset(begin)))?;
            let cached = match recorded.as_ref() {
                Some(inst) => self.cache.verified_aggregates(inst, at, end).await?,
                None => vec![],
            };
            let mut spans = cached.into_iter().peekable();
            while at < end {
                let boundary = spans
                    .peek()
                    .map_or(end, |part| part[0].0.ts - i64::from(base));
                ensure!(
                    boundary >= at && boundary <= end && boundary % i64::from(step) == 0,
                    "逐笔聚合片段与采样起点不匹配"
                );
                let (rows, openings) = if at == boundary {
                    let prints = spans.next().context("逐笔聚合片段为空")?;
                    if at >= index.start {
                        progress.add(prints.len() as u64 / factor, 0);
                    }
                    let (bars, times): (Vec<_>, Vec<_>) = prints.into_iter().unzip();
                    (bars, Some(times))
                } else {
                    let bars = self
                        .load(self.main, base, at, boundary, |reused, total| {
                            if at >= index.start {
                                progress.add(reused / factor, total / factor - reused / factor);
                            }
                        })
                        .await?;
                    (bars, None)
                };
                at = rows.last().context("缺少回测行情片段")?.ts;
                for (i, mut row) in super::candles(&rows, base, step)?.enumerate() {
                    if let Some(times) = &openings {
                        let n = factor as usize;
                        let begin = i * n;
                        row[2] = (begin..begin + n)
                            .find(|&j| times[j] < rows[j].ts as f64)
                            .map_or(row[0], |j| times[j]);
                    }
                    for field in row {
                        writer.write_all(&field.to_le_bytes())?;
                    }
                }
            }
            ensure!(
                at == end && writer.stream_position()? == offset(end),
                "历史行情分段长度不匹配"
            );
            if begin >= index.start {
                progress.loaded(begin);
            }
            end = begin;
        }
        writer.flush()?;
        drop(writer);
        crate::storage::hash_file(path)
    }

    async fn load(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<Vec<Bar>> {
        ensure!(from <= to, "公开历史行情区间倒序");
        if from == to {
            return Ok(Vec::new());
        }
        // The live auxiliary reader only needs a symbol and a volume factor.
        // Persist under the real contract specification shared by all readers.
        let peer;
        let instrument = if self.main.exchange == inst.exchange && self.main.symbol == inst.symbol {
            self.main
        } else {
            let venue = inst.exchange.parse()?;
            peer = crate::workbench::quotes::historical_page(|| {
                contracts::instrument(venue, &inst.symbol)
            })
            .await?;
            &peer
        };
        let mut at = from;
        let mut changes = vec![];
        let mut rows = vec![];
        while at < to {
            let end = (at + 30 * 86400).min(to);
            let (part, cached) = self
                .cache
                .bars(instrument, step, at, end, &mut changes)
                .await?;
            progress(cached, part.len() as u64);
            rows.extend(part);
            at = end;
        }
        self.record(changes)?;
        Ok(rows)
    }

    pub(in crate::workbench::calibration) fn finish(self) -> Result<Vec<Replacement>> {
        let mut changes = self
            .replacements
            .into_inner()
            .ok()
            .context("历史补源记录不可用")?;
        cache::coalesce(&mut changes);
        Ok(changes)
    }
}
