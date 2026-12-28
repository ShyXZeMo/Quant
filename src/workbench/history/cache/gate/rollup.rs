//! Stream public Gate trades in either file order and seal a complete
//! set of ascending UTC hours only after the full gzip passes its CRC.
use super::{Bar, HOUR, Result, Sample, confirmed, ensure};
use anyhow::Context;
use flate2::{
    Compression,
    read::{MultiGzDecoder, ZlibDecoder},
    write::ZlibEncoder,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};

const EXPANDED: u64 = 12 * 1024 * 1024 * 1024;
pub(super) type Blocks = BTreeMap<i64, Vec<u8>>;
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Edge {
    pub at: i64,
    pub id: u64,
    pub price: f64,
}

impl Edge {
    pub fn valid(&self, start: i64, end: i64) -> bool {
        (start..end).contains(&self.at) && self.id > 0 && (1e-12..=1e12).contains(&self.price)
    }
}

pub(super) struct Month {
    pub blocks: Blocks,
    pub edges: [Edge; 2],
}

#[derive(Default)]
struct Hours {
    at: i64,
    current: Vec<Sample>,
    blocks: Blocks,
}

fn pack(rows: &[Sample]) -> Result<Vec<u8>> {
    let mut output = ZlibEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut output, rows)?;
    Ok(output.finish()?)
}

impl Hours {
    fn flush(&mut self) -> Result<()> {
        if self.current.is_empty() {
            return Ok(());
        }
        self.current.sort_unstable_by_key(|(b, _)| b.ts);
        ensure!(
            self.blocks.insert(self.at, pack(&self.current)?).is_none(),
            "Gate 月档重复小时"
        );
        self.current.clear();
        Ok(())
    }

    fn push(&mut self, sample: Sample) -> Result<()> {
        let slot = (sample.0.ts - 1) / HOUR * HOUR;
        if self.at != slot {
            self.flush()?;
            self.at = slot;
        }
        self.current.push(sample);
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Trade {
    pub at: f64,
    pub id: u64,
    pub price: f64,
    pub size: f64,
}

// Both the candle builder and the optional order inspector read the same
// verified stream. Nothing is exposed until the final gzip CRC is checked.
pub(super) fn visit(
    input: impl Read,
    start: i64,
    end: i64,
    mut consume: impl FnMut(Trade, bool, bool) -> Result<()>,
) -> Result<[Edge; 2]> {
    let mut head = None;
    let mut tail = None;
    let mut descending = None;
    let mut stream =
        BufReader::with_capacity(128 * 1024, MultiGzDecoder::new(input).take(EXPANDED + 1));
    let mut line = String::with_capacity(80);
    // Gate can replay a burst of trades interleaved with new IDs, with
    // slightly later export timestamps. Keep the first time in file order.
    // Bound memory even on a multi-million-row month. A slot collision
    // never matches another ID and cannot mask a sequence discontinuity.
    const RECENT_IDS: u64 = 16_384;
    let mut recent: Vec<Option<Trade>> = vec![None; RECENT_IDS as usize];
    let mut last_time = start as f64;
    let mut last_id = 0u64;
    loop {
        line.clear();
        if stream.by_ref().take(513).read_line(&mut line)? == 0 {
            break;
        }
        ensure!(line.len() <= 512, "Gate 成交记录过长");
        let mut cols = line.trim_end().split(',');
        let mut field = || cols.next().map(str::trim).context("Gate 成交归档缺列");
        let at = field()?.parse::<f64>()?;
        let id = field()?.parse::<u64>()?;
        let price = field()?.parse::<f64>()?;
        let size = field()?.parse::<f64>()?;
        ensure!(
            at >= start as f64
                && at < end as f64
                && id > 0
                && (1e-12..=1e12).contains(&price)
                && size.is_finite()
                && size != 0.
                && cols.next().is_none(),
            "Gate 成交记录异常，编号 {id}"
        );
        let slot = &mut recent[(id % RECENT_IDS) as usize];
        if let Some(previous) = *slot
            && previous.id == id
        {
            ensure!(
                previous.price == price && previous.size == size && (previous.at - at).abs() <= 1.,
                "Gate 成交编号 {id} 重复且价格、带方向数量或时间冲突"
            );
            continue;
        }
        // Some older exports are newest first. Determine order only
        // after a second distinct ID, including same-time executions.
        let reversed = last_id != 0 && *descending.get_or_insert(id < last_id);
        ensure!(
            last_id == 0
                || if reversed {
                    id < last_id && at <= last_time
                } else {
                    id > last_id && at >= last_time
                },
            "Gate 成交时间或编号乱序，编号 {last_id} → {id}"
        );
        let trade = Trade {
            at,
            id,
            price,
            size,
        };
        *slot = Some(trade);
        let edge = Edge {
            at: at as i64,
            id,
            price,
        };
        head.get_or_insert(edge);
        tail = Some(edge);
        let contiguous = last_id == 0 || last_id.abs_diff(id) == 1;
        last_id = id;
        last_time = at;
        consume(trade, reversed, contiguous)?;
    }
    ensure!(stream.into_inner().limit() > 0, "Gate 成交月档展开超过限制");
    let mut edges = [head.context("缺少首笔成交")?, tail.context("缺少末笔成交")?];
    edges.sort_by_key(|e| e.id);
    Ok(edges)
}

// One pass even if a month has millions of prints. Don't close an empty
// slot unless there are consecutive IDs on both sides. A discontinuity
// leaves the affected slots absent for the normal research fallback.
pub(super) fn fold(input: impl Read, start: i64, end: i64, step: u32, unit: f64) -> Result<Month> {
    let mut output = Hours::default();
    let mut active: Option<Sample> = None;
    let mut verified = true;
    let width = i64::from(step);
    let edges = visit(
        input,
        start,
        end,
        |Trade {
             at, price, size, ..
         },
         reversed,
         contiguous| {
            let size = size.abs();
            let ts = (at as i64 / width + 1) * width;
            verified &= contiguous;
            if let Some((bar, first)) = &mut active
                && bar.ts == ts
            {
                bar.high = bar.high.max(price);
                bar.low = bar.low.min(price);
                if reversed {
                    bar.open = price;
                    *first = at;
                } else {
                    bar.close = price;
                }
                bar.volume += size;
                return Ok(());
            }
            if let Some((mut bar, first)) = active {
                bar.volume *= unit;
                bar.validate(step)?;
                if verified {
                    output.push((bar, first))?;
                }
                if contiguous && reversed {
                    // The first row seen in the older bucket is its last
                    // trade. Carry only that price into the empty slots.
                    for t in (ts + 1..=bar.ts - width).rev().step_by(step as usize) {
                        output.push((confirmed::empty(t, price), t as f64))?;
                    }
                } else if contiguous {
                    for t in (bar.ts + width..ts).step_by(step as usize) {
                        output.push((confirmed::empty(t, bar.close), t as f64))?;
                    }
                }
            }
            verified = contiguous;
            active = Some((
                Bar {
                    ts,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume: size,
                    ..Default::default()
                },
                at,
            ));
            Ok(())
        },
    )?;
    let (mut bar, first) = active.context("Gate 成交月档为空")?;
    bar.volume *= unit;
    bar.validate(step)?;
    if verified {
        output.push((bar, first))?;
    }
    output.flush()?;
    let empty = pack(&[])?;
    for at in (start..end).step_by(HOUR as usize) {
        output.blocks.entry(at).or_insert_with(|| empty.clone());
    }
    Ok(Month {
        blocks: output.blocks,
        edges,
    })
}

pub(super) fn unpack(raw: &[u8], slot: i64, step: u32) -> Result<Vec<Sample>> {
    let mut data = vec![];
    ZlibDecoder::new(raw)
        .take(1024 * 1024)
        .read_to_end(&mut data)?;
    let rows: Vec<Sample> = serde_json::from_slice(&data)?;
    let mut prev = slot;
    for (b, t) in &rows {
        b.validate(step)?;
        ensure!(
            b.ts > prev
                && b.ts <= slot + HOUR
                && b.visible() == b.ts
                && *t >= (b.ts - i64::from(step)) as f64
                && (b.volume > 0. && *t < b.ts as f64
                    || *t == b.ts as f64 && *b == confirmed::empty(b.ts, b.close)),
            "Gate 成交月档缓存时间无效"
        );
        prev = b.ts;
    }
    Ok(rows)
}
