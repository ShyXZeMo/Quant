//! One synchronized, reproducible signal candle for every execution close.
//! A venue common to price and volume is read once. All private market fields
//! (mark, funding and executable liquidity) stay on the execution tape.
use super::{history::cache::Cache, quotes, replay::check_range, tape::Source};
use crate::{config::Job, domain::Bar, exchange::venue::Venue, market::sources::Resolved};
use anyhow::{Context, Result, ensure};

fn merge(
    group: &Resolved,
    out: &mut Vec<Bar>,
    venue: Venue,
    rows: Vec<Bar>,
    step: u32,
    start: i64,
    end: i64,
) -> Result<()> {
    check_range(&rows, step, start, end)?;
    let price = group.price.contains(&venue);
    let volume = group.volume.contains(&venue);
    ensure!(price || volume, "返回未选中的行情来源");
    if out.is_empty() {
        out.extend(rows.iter().map(|b| Bar {
            ts: b.ts,
            ..Default::default()
        }));
    }
    ensure!(out.len() == rows.len(), "信号行情数量不一致");
    for (target, row) in out.iter_mut().zip(rows) {
        row.validate(step)?;
        ensure!(
            target.ts == row.ts && row.visible() == row.ts,
            "信号行情时间未对齐或尚不可见"
        );
        if price {
            target.open += row.open;
            target.high += row.high;
            target.low += row.low;
            target.close += row.close;
        }
        // Exchange adapters normalize contract lots to base currency.
        if volume {
            target.volume += row.volume;
        }
    }
    Ok(())
}
fn finish(group: &Resolved, out: &mut [Bar], step: u32) -> Result<()> {
    ensure!(
        !group.price.is_empty() && !group.volume.is_empty(),
        "信号行情没有选择来源"
    );
    let n = group.price.len() as f64;
    for b in out {
        b.open /= n;
        b.high /= n;
        b.low /= n;
        b.close /= n;
        b.validate(step)?;
    }
    Ok(())
}

pub(crate) async fn load(
    group: &Resolved,
    symbol: &str,
    step: u32,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<Bar>> {
    let width = i64::from(step);
    ensure!(
        step.is_multiple_of(60)
            && step >= 60
            && start >= 0
            && start <= end
            && end <= 253402300799
            && start % width == 0
            && end % width == 0,
        "独立信号行情须使用完整分钟的收盘区间"
    );
    if start == end {
        return Ok(vec![]);
    }
    ensure!(
        (end - start) / width <= 1_000_000,
        "独立信号行情超过 100 万根，请缩短区间或使用更大周期"
    );
    let mut out = Vec::new();
    for venue in group.candles() {
        let rows = Box::pin(async {
            let inst = Source::Public.instrument(venue.id(), symbol).await?;
            if let Some(cache) = cache {
                let mut rows = Vec::new();
                let mut changes = Vec::new();
                let mut cursor = start;
                while cursor < end {
                    let hi = super::history::next_month(cursor)?.min(end);
                    rows.extend(cache.bars(&inst, step, cursor, hi, &mut changes).await?.0);
                    ensure!(changes.is_empty(), "独立信号行情不允许跨所替补");
                    cursor = hi;
                }
                Ok(rows)
            } else if end == start + width && matches!(step, 60 | 300) {
                Ok(vec![quotes::closed(&inst, step, start).await?])
            } else {
                Source::Public
                    .bars(
                        &inst,
                        if step.is_multiple_of(300) { 300 } else { 60 },
                        step,
                        start,
                        end,
                    )
                    .await
            }
        })
        .await
        .with_context(|| format!("读取 {} {symbol} 信号行情", venue.id()))?;
        merge(group, &mut out, venue, rows, step, start, end)
            .with_context(|| format!("校验 {} {symbol} 信号行情", venue.id()))?;
    }
    finish(group, &mut out, step)?;
    Ok(out)
}

pub(super) async fn next(
    job: &Job,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<Bar>> {
    let Some(s) = job.data.data_sources.as_ref().filter(|s| s.custom_bars()) else {
        return Ok(vec![]);
    };
    let account = job.instrument.exchange.parse()?;
    let group = Resolved::from_input(Some(s), account, account, &job.data.aggregate_exchanges)?;
    Box::pin(load(
        &group,
        &job.instrument.symbol,
        job.data.interval_secs,
        start,
        end,
        cache,
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use Venue::*;
    fn candle(n: f64) -> Bar {
        Bar {
            ts: 300,
            open: n,
            high: n + 3.,
            low: n - 1.,
            close: n + 1.,
            volume: n * 2.,
            mark: Some(43.),
            funding_bps: Some(1.),
            liquidity_lots: Some(9),
            ..Default::default()
        }
    }
    #[test]
    fn independent_fields_never_copy_execution_metadata() -> Result<()> {
        let group = Resolved {
            price: [Okx, Binance].into(),
            volume: [Gate, Okx].into(),
            open_interest: [Bitget].into(),
        };
        let mut out = Vec::new();
        for (venue, n) in [(Gate, 75.), (Okx, 100.), (Binance, 120.)] {
            merge(&group, &mut out, venue, vec![candle(n)], 300, 0, 300)?;
        }
        finish(&group, &mut out, 300)?;
        let b = out[0];
        assert_eq!(
            (b.open, b.high, b.low, b.close, b.volume),
            (110., 113., 109., 111., 350.)
        );
        assert_eq!(
            (b.mark, b.funding_bps, b.liquidity_lots),
            (None, None, None)
        );
        Ok(())
    }
    #[test]
    fn missing_delayed_or_unselected_legs_fail_closed() {
        let group = Resolved {
            price: [Gate].into(),
            volume: [Okx].into(),
            open_interest: [Binance].into(),
        };
        let mut out = Vec::new();
        assert!(merge(&group, &mut out, Okx, vec![], 300, 0, 300).is_err());
        assert!(merge(&group, &mut out, Bitget, vec![candle(20.)], 300, 0, 300).is_err());
        assert!(
            merge(
                &group,
                &mut out,
                Gate,
                vec![Bar {
                    visible_at: Some(600),
                    ..candle(20.)
                }],
                300,
                0,
                300
            )
            .is_err()
        );
    }
}
