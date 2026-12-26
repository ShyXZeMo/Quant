//! Reconstructed openings are chart evidence, not native candles. Never
//! publish them under the research cache key or use them in live execution.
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
fn reconcile(rows: &[(Bar, f64)], candles: &[Bar], step: u32, tick: f64) -> Result<()> {
    let chunks = rows.chunks_exact((300 / step) as usize);
    ensure!(
        chunks.len() == candles.len() && chunks.remainder().is_empty(),
        "缺少交叉校验的合约行情"
    );
    for (slice, c) in chunks.zip(candles) {
        let sum = slice.iter().map(|(b, _)| b.volume).sum::<f64>();
        let high = slice.iter().map(|(b, _)| b.high).fold(0., f64::max);
        let low = slice
            .iter()
            .map(|(b, _)| b.low)
            .fold(f64::INFINITY, f64::min);
        let last = slice.last().unwrap().0;
        ensure!(
            last.ts == c.ts
                && [
                    (slice[0].0.open, c.open),
                    (last.close, c.close),
                    (high, c.high),
                    (low, c.low)
                ]
                .iter()
                .all(|(x, y)| (x - y).abs() <= tick.max(y * 0.00005) + 1e-9)
                && (sum - c.volume).abs() <= c.volume * 0.001 + 1e-8,
            "公开成交与已收盘合约行情未通过核对"
        );
    }
    Ok(())
}

impl Cache {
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
            .fetch_optional(&self.0)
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
            let reference = history::range(inst, 300, at - 300, to).await?;
            check_range(&reference, 300, at - 300, to)?;
            let previous = reference.first().context("缺少首笔前收盘")?.close;
            let rows = gate::closed(inst, step, at, to, previous).await?;
            validate(&rows, step, at, to)?;
            reconcile(&rows, &reference[1..], step, inst.tick_size)?;
            sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
                .bind(&key)
                .bind(at)
                .bind(serde_json::to_vec(&rows)?)
                .execute(&self.0)
                .await?;
            return Ok(rows);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        rows[3].0.volume = 0.;
        assert!(reconcile(&rows, &bars, 10, 0.01).is_err());
        assert!(validate(&rows, 10, 0, 300).is_err());
        rows[3].1 = 40.;
        validate(&rows, 10, 0, 300)?;
        assert!(validate(&rows[1..], 10, 0, 300).is_err());
        Ok(())
    }
}
