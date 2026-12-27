//! A fresh chart replay can begin in the middle of a Gate archive gap.
//! The model needs a few minutes *before* the replay. Only that prefix
//! may be obtained from checked trades. Never shift the first replay bar.
use super::{Bar, Cache, Instrument, Result, chart_grid, complete, ensure};
use crate::workbench::{history, tape};
use anyhow::Context;

pub(super) async fn gate(
    cache: &Cache,
    market: &Instrument,
    price: &Instrument,
    samples: &[Bar],
    base: u32,
    from: i64,
    to: i64,
) -> Result<Vec<Bar>> {
    let native =
        |end| async move { chart_grid(history::range(price, 60, from, end).await, 60, from, end) };
    if let Some(rows) = native(to).await? {
        return Ok(rows);
    }
    // A normal continuation has no missing prefix and needs no extra fetch.
    let left = samples.first().context("价格补算缺少首根采样")?.ts - i64::from(base);
    let split = left.max(from);
    ensure!(split <= to && split % 60 == 0, "价格补算与采样起点不符");
    let tail = tape::aggregate(samples.to_vec(), base, 60, split, to);
    complete(&tail, 60, split, to)?;
    if split == from {
        return Ok(tail);
    }
    let mut rows = match native(split).await? {
        Some(rows) => rows,
        None => {
            prefix(from, split, |a, b| async move {
                if let Some(rows) = cache.native(market, 60, a, b).await? {
                    return Ok(rows);
                }
                Ok(cache
                    .chart_prints(market, 60, a, b)
                    .await?
                    .into_iter()
                    .map(|(bar, _)| bar)
                    .collect())
            })
            .await?
        }
    };
    rows.extend(tail);
    complete(&rows, 60, from, to)?;
    Ok(rows)
}

// chart_prints checks each closed five-minute group against the same
// contract. Round only the left edge outwards. No trade at or after the
// start of the replay can enter these warm-up candles.
async fn prefix<F: Future<Output = Result<Vec<Bar>>> + Send>(
    from: i64,
    end: i64,
    mut read: impl FnMut(i64, i64) -> F,
) -> Result<Vec<Bar>> {
    ensure!(
        from >= 0
            && from % 60 == 0
            && end % 300 == 0
            && from < end
            && end - from <= 86400 + 12 * 60,
        "预热分钟线范围无效"
    );
    let mut at = from / 300 * 300;
    let mut rows = Vec::new();
    while at < end {
        let stop = ((at / 3600 + 1) * 3600).min(end);
        let block = read(at, stop).await?;
        complete(&block, 60, at, stop)?;
        for b in block {
            b.validate(60)?;
            ensure!(b.visible() == b.ts, "预热分钟线尚不可见");
            if b.ts > from {
                rows.push(b);
            }
        }
        at = stop;
    }
    complete(&rows, 60, from, end)?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    const T: i64 = 1_800_000_000;
    fn bars(a: i64, b: i64) -> Vec<Bar> {
        (a + 60..=b)
            .step_by(60)
            .map(|ts| Bar {
                ts,
                open: 1.,
                high: 2.,
                low: 1.,
                close: 2.,
                volume: 1.,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn distinguish_sparse_candles_from_invalid_input() -> Result<()> {
        let from = T - 720;
        let eligible = |rows| chart_grid(Ok(rows), 60, from, T);
        assert!(eligible(bars(from, T))?.is_some());
        let mut rows = bars(from, T);
        rows.remove(5);
        assert!(eligible(rows.clone())?.is_none());
        rows[4] = rows[3];
        assert!(eligible(rows).is_err());
        assert!(eligible(bars(from, T + 60)).is_err());
        assert!(chart_grid(Err(anyhow::anyhow!("not authorized")), 60, from, T).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn only_read_missing_past_and_trim_the_leading_bucket() -> Result<()> {
        let mut seen = vec![];
        let rows = prefix(T - 13 * 60, T + 300, |a, b| {
            seen.push((a, b));
            ready(Ok(bars(a, b)))
        })
        .await?;
        assert_eq!(seen, [(T - 900, T), (T, T + 300)]);
        assert_eq!(rows, bars(T - 13 * 60, T + 300));
        Ok(())
    }

    #[tokio::test]
    async fn never_bridge_a_gap_duplicate_late_or_future_minute() {
        for variant in 0..4 {
            let result = prefix(T - 720, T, |a, b| {
                let mut v = bars(a, b);
                match variant {
                    0 => {
                        v.remove(3);
                    }
                    1 => v[5] = v[4],
                    2 => v[4].visible_at = Some(T + 20),
                    _ => v.last_mut().unwrap().ts = T + 60,
                }
                ready(Ok(v))
            })
            .await;
            assert!(result.is_err());
        }
        for (a, b) in [
            (T - 86400 - 780, T),
            (T - 599, T),
            (T - 720, T + 60),
            (T, T),
        ] {
            assert!(prefix(a, b, |_, _| ready(Ok(vec![]))).await.is_err());
        }
    }
}
