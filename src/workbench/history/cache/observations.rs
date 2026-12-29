//! Reconstructed openings remain separate from native candle files. A
//! historical estimate may read verified samples. Never publish them
//! under a native research cache key or use them in live execution.
use super::{Bar, Cache, HOUR, Instrument, Result, check_range, ensure, fingerprint};
use crate::{exchange::public::history::gate, workbench::history};
use anyhow::Context;
type Prints = Vec<(Bar, f64)>;

fn validate(rows: &[(Bar, f64)], step: u32, from: i64, to: i64) -> Result<()> {
    let width = i64::from(step);
    ensure!(
        rows.len() as i64 * width == to - from,
        "缓存的逐笔聚合长度错误"
    );
    for (i, (b, at)) in rows.iter().enumerate() {
        b.validate(step)?;
        ensure!(
            b.ts == from + (i as i64 + 1) * width
                && b.visible() == b.ts
                && *at >= (b.ts - width) as f64
                && (*at < b.ts as f64 && b.volume > 0.
                    || *at == b.ts as f64 && b.volume == 0. && b.high == b.low),
            "逐笔聚合窗口无效"
        );
    }
    Ok(())
}

// Check independent five-minute closes. Boundary matches can be reported
// several milliseconds late. Allow at most half a basis point or one tick,
// but never fill missing volume from the future or invent a trade.
fn reconcile(rows: &[(Bar, f64)], candles: &[Bar], step: u32, tick: f64) -> Result<Vec<usize>> {
    let chunks = rows.chunks_exact((300 / step) as usize);
    ensure!(
        chunks.len() == candles.len() && chunks.remainder().is_empty(),
        "缺少交叉校验的合约行情"
    );
    let mut disputed = vec![];
    for (i, (slice, c)) in chunks.zip(candles).enumerate() {
        // Empty samples carry the previous close, but are not trades.
        // In particular they must never override the first actual open.
        let actual = slice.iter().map(|(b, _)| *b).filter(|b| b.volume > 0.);
        let first = actual.clone().next().unwrap_or(slice[0].0);
        let last = actual.clone().next_back().unwrap_or(first);
        let (high, low, sum) = actual.fold((first.high, first.low, 0.), |(h, l, v), b| {
            (h.max(b.high), l.min(b.low), v + b.volume)
        });
        let pairs = [
            (first.open, c.open),
            (last.close, c.close),
            (high, c.high),
            (low, c.low),
        ];
        ensure!(
            slice.last().unwrap().0.ts == c.ts
                && pairs
                    .iter()
                    .all(|(x, y)| (x - y).abs() <= tick.max(y * 0.00005) + 1e-9),
            "公开成交与合约行情价格不一致，收盘于 {}",
            c.ts
        );
        let difference = (sum - c.volume).abs();
        if difference > c.volume * 0.001 + 1e-8 {
            // Never accept even a modest size discrepancy on OHLC alone.
            // Demand a second read with matching prints and adjacent IDs.
            ensure!(
                pairs.iter().all(|(x, y)| x == y) && difference <= c.volume * 0.005 + 1e-8,
                "公开成交与合约行情数量不一致，收盘于 {}",
                c.ts
            );
            disputed.push(i);
        }
    }
    Ok(disputed)
}

// The chart keeps the first-trade timestamps in its own cache. Research
// may request the same validation without publishing to that cache.
pub(in crate::workbench::history) async fn verified_prints(
    cache: &Cache,
    inst: &Instrument,
    step: u32,
    at: i64,
    to: i64,
) -> Result<Prints> {
    ensure!(
        matches!(step, 1 | 5 | 10 | 30 | 60)
            && at % 300 == 0
            && to % 300 == 0
            && at < to
            && to - at <= HOUR,
        "逐笔核验窗口无效"
    );
    if gate::archive_only(at - 60, chrono::Utc::now().timestamp()) {
        // The exchange's monthly candles can omit a busy interval across
        // every timeframe. For older prints validate the complete trade
        // archive itself, including IDs and CRC, not a coarser candle.
        let rows = cache.gate_trades(inst, step, at, to).await?;
        validate(&rows, step, at, to)?;
        return Ok(rows);
    }
    let reference = history::range(inst, 300, at - 300, to).await?;
    check_range(&reference, 300, at - 300, to)?;
    let previous = reference.first().context("缺少首笔前收盘")?.close;
    let rows = gate::closed(inst, step, at, to, previous).await?;
    validate(&rows, step, at, to)?;
    for i in reconcile(&rows, &reference[1..], step, inst.tick_size)? {
        let count = 300 / step as usize;
        gate::confirm_volume(
            inst,
            step,
            reference[i].ts,
            reference[i].close,
            &rows[i * count..(i + 1) * count],
        )
        .await?;
    }
    Ok(rows)
}

impl Cache {
    /// Return the verified spans, including those on either side of a
    /// hole. Requesting a longer period must not discard a native prefix.
    pub(in crate::workbench) async fn verified_aggregates(
        &self,
        inst: &Instrument,
        start: i64,
        end: i64,
    ) -> Result<Vec<Prints>> {
        ensure!(
            inst.exchange == "gate"
                && start < end
                && end - start <= 86400
                && start % 10 == 0
                && end % 10 == 0,
            "历史聚合范围无效"
        );
        let key = fingerprint(&("chart-trades-v1", inst, 10_u32))?;
        let chunks: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT slot,data FROM candle_chunks WHERE feed=? AND slot>=? AND slot<? AND length(data)<=1048576 ORDER BY slot",
        ).bind(key).bind(start / HOUR * HOUR).bind(end).fetch_all(&self.pool).await?;
        let mut data = Vec::<Prints>::new();
        for (slot, bytes) in chunks {
            let Ok(block) = serde_json::from_slice::<Prints>(&bytes) else {
                continue;
            };
            let until = slot + block.len() as i64 * 10;
            if slot % 300 != 0
                || until % 300 != 0
                || until > (slot / HOUR + 1) * HOUR
                || validate(&block, 10, slot, until).is_err()
            {
                continue;
            }
            for (bar, first) in block
                .into_iter()
                .filter(|(b, _)| b.ts > start && b.ts <= end)
            {
                if let Some(rows) = data.last_mut() {
                    let after = rows.last().unwrap().0.ts;
                    if bar.ts <= after {
                        // Two differently sized reads can overlap within an hour.
                        // Never silently choose between conflicting observations.
                        let i = (bar.ts - rows[0].0.ts) / 10;
                        ensure!(
                            i >= 0 && rows.get(i as usize) == Some(&(bar, first)),
                            "同一逐笔聚合时段存在不同价格或首笔时间"
                        );
                        continue;
                    }
                    if bar.ts == after + 10 {
                        rows.push((bar, first));
                        continue;
                    }
                }
                data.push(vec![(bar, first)]);
            }
        }
        Ok(data)
    }

    /// Use a cached prefix when available. On a miss limit one pass to a
    /// single hour so other workspaces also get a turn during a long repair.
    pub(crate) async fn chart_prints(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<Prints> {
        ensure!(
            inst.exchange == "gate"
                && matches!(step, 1 | 5 | 10 | 30 | 60)
                && start % 300 == 0
                && end % 300 == 0
                && start < end
                && end - start <= 86400,
            "逐笔补算参数无效"
        );
        let key = fingerprint(&("chart-trades-v1", inst, step))?;
        let mut at = start;
        let mut data = Vec::new();
        while at < end {
            let to = ((at / HOUR + 1) * HOUR).min(end);
            let bytes: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT data FROM candle_chunks WHERE feed=? AND slot=? AND length(data)<=1048576",
            )
            .bind(&key)
            .bind(at)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(bytes) = bytes
                && let Ok(rows) = serde_json::from_slice::<Prints>(&bytes)
                && validate(&rows, step, at, to).is_ok()
            {
                data.extend(rows);
                at = to;
                continue;
            }
            if !data.is_empty() {
                break;
            }
            let rows = verified_prints(self, inst, step, at, to).await?;
            // Old prints already have a dedicated monthly cache. Publishing
            // an entire group as chart observations would later let a chart
            // repair overwrite intact candles in a historical replay.
            if gate::archive_only(at - 60, chrono::Utc::now().timestamp()) {
                return Ok(rows);
            }
            sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
                .bind(&key)
                .bind(at)
                .bind(serde_json::to_vec(&rows)?)
                .execute(&self.pool)
                .await?;
            return Ok(rows);
        }
        Ok(data)
    }
}

// A downloadable CSV can be sparse. Repair only incomplete five-minute
// groups, including a missing first or last sample. Keep verified native
// groups intact and never turn malformed or duplicate rows into a gap.
fn missing_buckets(rows: &[Bar], step: u32, start: i64, end: i64) -> Result<Vec<i64>> {
    let width = i64::from(step);
    ensure!(
        matches!(step, 10 | 60)
            && start % 300 == 0
            && end % 300 == 0
            && start < end
            && end - start <= 86400,
        "归档补算窗口无效"
    );
    let mut previous = start;
    for b in rows {
        b.validate(step)?;
        ensure!(
            b.ts > previous && b.ts <= end && b.ts % width == 0 && b.visible() == b.ts,
            "归档时间异常，暂不补算"
        );
        previous = b.ts;
    }
    let mut missing = vec![];
    let mut at = 0;
    for t in (start..end).step_by(300) {
        let n = rows[at..].partition_point(|b| b.ts <= t + 300);
        if n as i64 * width != 300 {
            missing.push(t);
        }
        at += n;
    }
    Ok(missing)
}

impl Cache {
    /// Decimal opening times are present only in the buckets derived from trades.
    pub(in crate::workbench) async fn chart_archive(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
        raw: Vec<Bar>,
    ) -> Result<Vec<(Bar, Option<f64>)>> {
        let missing = missing_buckets(&raw, step, start, end)?;
        let mut out = Vec::with_capacity(((end - start) / i64::from(step)) as usize);
        let mut at = 0;
        for t in missing {
            let left = raw.partition_point(|b| b.ts <= t);
            out.extend(raw[at..left].iter().map(|b| (*b, None)));
            let block = self.chart_prints(inst, step, t, t + 300).await?;
            ensure!(block.len() == 300 / step as usize, "补算逐笔窗口不完整");
            if gate::archive_only(t - 60, chrono::Utc::now().timestamp()) {
                // Keep every existing native candle exactly as published.
                for (bar, first) in block {
                    out.push(match raw.binary_search_by_key(&bar.ts, |r| r.ts) {
                        Ok(i) => (raw[i], None),
                        Err(_) => (bar, Some(first)),
                    });
                }
            } else {
                out.extend(block.into_iter().map(|(b, first)| (b, Some(first))));
            }
            at = raw.partition_point(|b| b.ts <= t + 300);
        }
        out.extend(raw[at..].iter().map(|b| (*b, None)));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_contiguous_same_workspace_aggregates_can_be_replayed() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = crate::storage::Store::open(tmp.path()).await?;
        let cache = Cache::workspace(&db, "one").await?;
        let other = Cache::workspace(&db, "two").await?;
        let inst = crate::workbench::tape::Source::Sample
            .instrument("gate", "ETH_USDT")
            .await?;
        let key = fingerprint(&("chart-trades-v1", &inst, 10_u32))?;
        let t = 1_800_000_000_i64;
        for offset in [0, 300, 900] {
            let begin = t + offset;
            let rows: Prints = (1..=30)
                .map(|i| {
                    let ts = begin + i * 10;
                    (
                        Bar {
                            ts,
                            open: 100.,
                            close: 100.,
                            high: 100.,
                            low: 100.,
                            volume: 1.,
                            ..Bar::default()
                        },
                        (ts - 10) as f64 + 0.75,
                    )
                })
                .collect();
            sqlx::query("INSERT INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
                .bind(&key)
                .bind(begin)
                .bind(serde_json::to_vec(&rows)?)
                .execute(&cache.pool)
                .await?;
        }
        let rows = cache.verified_aggregates(&inst, t + 20, t + 580).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].len(), 56);
        assert_eq!(rows[0][0].1, t as f64 + 20.75);
        let spans = cache.verified_aggregates(&inst, t, t + 1200).await?;
        assert_eq!(spans.iter().map(Vec::len).collect::<Vec<_>>(), [60, 30]);
        assert_eq!(&spans[0][2..58], rows[0]);
        assert_eq!(spans[1][0].1, t as f64 + 900.75);
        assert!(
            other
                .verified_aggregates(&inst, t, t + 600)
                .await?
                .is_empty()
        );
        assert!(cache.native(&inst, 10, t, t + 600).await?.is_none());
        sqlx::query("UPDATE candle_chunks SET data=x'00' WHERE slot=?")
            .bind(t)
            .execute(&cache.pool)
            .await?;
        let rest = cache.verified_aggregates(&inst, t, t + 600).await?;
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0], spans[0][30..]);
        Ok(())
    }

    #[test]
    fn detects_sparse_edges_and_a_long_gap_without_relaxing_the_time_grid() -> Result<()> {
        let start = 1_800_000_000;
        let make = |i: i64| Bar {
            ts: start + 10 * i,
            open: 1.,
            high: 1.,
            low: 1.,
            close: 1.,
            volume: 1.,
            ..Default::default()
        };
        let mut rows: Vec<_> = (1..=150)
            .filter(|i| *i != 1 && !(71..104).contains(i) && *i != 150)
            .map(make)
            .collect();
        assert_eq!(
            missing_buckets(&rows, 10, start, start + 1500)?,
            vec![start, start + 600, start + 900, start + 1200]
        );
        rows.push(make(149));
        assert!(missing_buckets(&rows, 10, start, start + 1500).is_err());
        rows.clear();
        assert_eq!(
            missing_buckets(&rows, 60, start, start + 600)?,
            vec![start, start + 300]
        );
        Ok(())
    }

    #[test]
    fn sparse_or_off_grid_trade_pages_cannot_mask_a_chart_gap() -> Result<()> {
        let sample = Bar {
            ts: 300,
            open: 5.,
            high: 5.,
            low: 5.,
            close: 5.,
            volume: 1.,
            ..Default::default()
        };
        let mut rows: Vec<_> = (1..=30)
            .map(|i| {
                (
                    Bar {
                        ts: i * 10,
                        ..sample
                    },
                    (i * 10 - 5) as f64,
                )
            })
            .collect();
        let bars = [Bar {
            volume: 30.,
            ..sample
        }];
        validate(&rows, 10, 0, 300)?;
        reconcile(&rows, &bars, 10, 0.01)?;
        let mut idle = rows.clone();
        idle[0] = (
            Bar {
                ts: 10,
                open: 33.,
                high: 33.,
                low: 33.,
                close: 33.,
                ..Default::default()
            },
            10.,
        );
        let actual = [Bar {
            volume: 29.,
            ..sample
        }];
        assert!(reconcile(&idle, &actual, 10, 0.01)?.is_empty());
        let mut revised = [Bar {
            volume: 30.11,
            ..sample
        }];
        assert_eq!(reconcile(&rows, &revised, 10, 0.01)?, vec![0]);
        revised[0].close += 0.001;
        assert!(reconcile(&rows, &revised, 10, 0.01).is_err());
        rows[3].0.volume = 0.;
        assert!(reconcile(&rows, &bars, 10, 0.01).is_err());
        assert!(validate(&rows, 10, 0, 300).is_err());
        rows[3].1 = 40.;
        validate(&rows, 10, 0, 300)?;
        assert!(validate(&rows[1..], 10, 0, 300).is_err());
        Ok(())
    }
}
