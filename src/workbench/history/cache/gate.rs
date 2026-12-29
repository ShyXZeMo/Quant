//! Gate futures prints outside the public REST horizon. The compressed
//! prefix is resumable. Only hour-sized, CRC-checked aggregates are
//! published, in a namespace distinct from candles and live observations.
use super::{Bar, Cache, HOUR, Instrument, Result, ensure, fingerprint};
use crate::{
    market::collector::gate_parts,
    workbench::{
        history::{self, confirmed},
        quotes, tape,
    },
};
use anyhow::Context;
mod details;
mod rollup;
use rollup::{Edge, fold, unpack};
use std::path::Path;
use tokio::sync::{Semaphore, SemaphorePermit};

static DOWNLOAD: Semaphore = Semaphore::const_new(1);
type Sample = (Bar, f64);

struct Slice {
    edges: [Edge; 2],
    data: Vec<Sample>,
}

fn join_quiet(data: &mut Vec<Sample>, older: Edge, newer: Edge, step: i64, from: i64, to: i64) {
    if older.id.checked_add(1) != Some(newer.id) || older.at >= newer.at {
        return;
    }
    let first = (older.at / step + 1) * step;
    let end = newer.at / step * step;
    for t in (first.max(from) + step..=end.min(to)).step_by(step as usize) {
        data.push((confirmed::empty(t, older.price), t as f64));
    }
}

// Aggregate only complete contiguous groups. An empty opening bucket
// cannot advance the first tradable price of a coarser candle.
fn coarser(rows: Vec<Sample>, base: u32, step: u32) -> Vec<Sample> {
    if base == step {
        return rows;
    }
    let index = |(b, _): &Sample| (b.ts - 1) / i64::from(step);
    let mut out = vec![];
    for block in rows.chunk_by(|a, b| index(a) == index(b)) {
        if block.len() != (step / base) as usize {
            continue;
        }
        let (last, rest) = block.split_last().unwrap();
        let first = block
            .iter()
            .find(|(b, _)| b.volume > 0.)
            .map_or(last.0.ts as f64, |s| s.1);
        let prefix: Vec<_> = rest.iter().map(|s| s.0).collect();
        out.push((tape::combine_tail(&prefix, last.0), first));
    }
    out
}

impl Cache {
    async fn hours(&self, key: &str, step: u32, from: i64, to: i64) -> Result<Option<Slice>> {
        let start = history::month_start(from)?;
        let end = history::next_month(from)?;
        let info: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM candle_chunks WHERE feed=? AND slot=? AND length(data)<=512",
        )
        .bind(key)
        .bind(-start)
        .fetch_optional(&self.pool)
        .await?;
        let Some(edges) = info
            .and_then(|b| serde_json::from_slice::<[Edge; 2]>(&b).ok())
            .filter(|e| {
                e[0].valid(start, end)
                    && e[1].valid(start, end)
                    && e[0].id <= e[1].id
                    && e[0].at <= e[1].at
            })
        else {
            return Ok(None);
        };
        let first = from / HOUR * HOUR;
        let chunks: Vec<(i64,Vec<u8>)> = sqlx::query_as("SELECT slot,data FROM candle_chunks WHERE feed=? AND slot>=? AND slot<? AND length(data)<=1048576 ORDER BY slot")
            .bind(key).bind(first).bind(to).fetch_all(&self.pool).await?;
        if chunks.len() as i64 != (to - 1 - first) / HOUR + 1 {
            return Ok(None);
        }
        tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            for (i, (slot, bytes)) in chunks.into_iter().enumerate() {
                if slot != first + i as i64 * HOUR {
                    return Ok(None);
                }
                let Ok(group) = unpack(&bytes, slot, step) else {
                    return Ok(None);
                };
                out.extend(group.into_iter().filter(|(b, _)| b.ts > from && b.ts <= to));
            }
            Ok(Some(Slice { edges, data: out }))
        })
        .await?
    }

    pub(in crate::workbench::history) async fn gate_trades(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
    ) -> Result<Vec<Sample>> {
        let start = history::month_start(from)?;
        let end = history::next_month(from)?;
        inst.validate()?;
        ensure!(
            inst.exchange == "gate"
                && matches!(step, 1 | 5 | 10 | 30 | 60 | 300)
                && from < to
                && to <= end
                && from % i64::from(step) == 0
                && to % i64::from(step) == 0,
            "Gate 成交月档区间错误"
        );
        let base = if step >= 10 { 10 } else { 1 };
        let width = i64::from(base);
        let Slice {
            edges: [first, last],
            mut data,
        } = self.trade_slice(inst, base, from, to).await?;
        // A sparse pair can go quiet across UTC month boundaries. Inspect
        // the adjacent month's boundary only if this slice actually needs
        // it. Missing neighbours are not a licence to invent liquidity.
        if first.at / width * width > from
            && let Some(prev) = self.neighbour(inst, base, start - width, start).await?
        {
            join_quiet(&mut data, prev[1], first, width, from, to);
            data.sort_unstable_by_key(|s| s.0.ts);
        }
        if (last.at / width + 1) * width < to
            && let Some(next) = self.neighbour(inst, base, end, end + width).await?
        {
            join_quiet(&mut data, last, next[0], width, from, to);
        }
        Ok(coarser(data, base, step))
    }

    async fn neighbour(
        &self,
        inst: &Instrument,
        base: u32,
        from: i64,
        to: i64,
    ) -> Result<Option<[Edge; 2]>> {
        match self.trade_slice(inst, base, from, to).await {
            Ok(part) => Ok(Some(part.edges)),
            Err(e) if quotes::missing(&e) || quotes::temporary(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn trade_slice(&self, inst: &Instrument, step: u32, from: i64, to: i64) -> Result<Slice> {
        let start = history::month_start(from)?;
        let key = fingerprint(&(
            "gate-trade-hours-v2",
            &inst.symbol,
            inst.contract_size,
            step,
        ))?;
        if let Some(rows) = self.hours(&key, step, from, to).await? {
            return Ok(rows);
        }
        let slot = DOWNLOAD.acquire().await?;
        if let Some(rows) = self.hours(&key, step, from, to).await? {
            return Ok(rows);
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::jobs::Preparation::transfer("", "", 0, 0)
            }
        }
        let _reset = Reset;
        let unit = inst.contract_size;
        let (_slot, chunks) = self
            .read_month(
                slot,
                &inst.symbol,
                start,
                |month, received, total| {
                    crate::jobs::Preparation::transfer(&inst.symbol, month, received, total)
                },
                move |input, start, end| fold(input, start, end, step, unit),
            )
            .await?;
        let mut tx = self.pool.begin().await?;
        let mut hours = chunks.blocks;
        // Negative month keys are metadata, positive slots are UTC hours.
        hours.insert(-start, serde_json::to_vec(&chunks.edges)?);
        for (hour, bytes) in hours {
            sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
                .bind(&key)
                .bind(hour)
                .bind(bytes)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.hours(&key, step, from, to)
            .await?
            .context("Gate 成交月档缓存校验失败")
    }

    async fn read_month<T: Send + 'static>(
        &self,
        slot: SemaphorePermit<'static>,
        symbol: &str,
        start: i64,
        mut progress: impl FnMut(&str, u64, u64) + Send,
        parse: impl FnOnce(std::fs::File, i64, i64) -> Result<T> + Send + 'static,
    ) -> Result<(SemaphorePermit<'static>, T)> {
        crate::exchange::venue::Venue::Gate.contract(symbol)?;
        let month = history::date(start)?.format("%Y%m").to_string();
        let end = history::next_month(start)?;
        tokio::fs::create_dir_all(&self.gate_months).await?;
        let ready = self.gate_months.join(format!("{symbol}-{month}.gate-gz"));
        let path = if ready.is_file() {
            ready.clone()
        } else {
            ready.with_extension("part")
        };
        let input = gate_parts::trades(&path, symbol, &month, |got, total| {
            progress(&month, got, total)
        })
        .await
        .with_context(|| format!("读取 Gate {symbol} {month} 官方成交月档失败"))?;
        // If the client leaves during validation, keep the file permit
        // until the blocking reader has actually released the handle.
        let (slot, read) = tokio::task::spawn_blocking(move || {
            let read = parse(input, start, end);
            if read.is_ok() {
                retain_recent(&path, &ready);
            } else {
                let _ = std::fs::remove_file(&path);
            }
            (slot, read)
        })
        .await?;
        Ok((
            slot,
            read.with_context(|| format!("Gate {symbol} {month} 成交月档校验失败"))?,
        ))
    }
}

// A focused order lookup needs the original signed trade sizes. Keep just
// one compressed source in this workspace, independent of the hourly cache.
// Interrupted .part files have separate lifetimes and can still resume.
fn retain_recent(path: &Path, ready: &Path) {
    if !path.metadata().is_ok_and(|m| m.len() <= 384 * 1024 * 1024) {
        let _ = std::fs::remove_file(path);
        return;
    }
    if path != ready && std::fs::rename(path, ready).is_err() {
        return;
    }
    let Some(dir) = ready.parent() else { return };
    let Ok(files) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in files.flatten() {
        let old = entry.path();
        if old != ready
            && old.extension().is_some_and(|v| v == "gate-gz")
            && entry.file_type().is_ok_and(|t| t.is_file())
            && let Some((symbol, month)) = old
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.rsplit_once('-'))
            && quotes::symbol_ok(symbol)
            && month.len() == 6
            && month.bytes().all(|b| b.is_ascii_digit())
        {
            let _ = std::fs::remove_file(old);
        }
    }
}

#[cfg(test)]
mod tests;
