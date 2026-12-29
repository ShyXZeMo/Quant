//! One synchronized, reproducible signal candle for every execution close.
//! A venue common to price and volume is read once. All private market fields
//! (mark, funding and executable liquidity) stay on the execution tape.
use super::{history::cache::Cache, quotes, replay::check_range, tape::Source};
use crate::market::archive::Replacement;
use crate::{
    config::Job,
    domain::Bar,
    exchange::venue::{MarketGroup, Venue},
    market::sources::Resolved,
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
type History<'a> = (&'a Cache, &'a mut Vec<Replacement>);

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

// A replacement cannot be a second copy of a member of the same
// basket. Price and volume may still independently use the same venue.
fn peers(group: &Resolved, venue: Venue) -> MarketGroup {
    let mut other = MarketGroup::new();
    for channel in [&group.price, &group.volume] {
        if channel.contains(&venue) {
            other.extend(channel);
        }
    }
    other.remove(&venue);
    other
}
/// Reserve a substitute only for the exact range in which another member
/// already uses it. Price and volume may share a source across separate baskets.
fn allocations(
    used: &[Replacement],
    peers: &MarketGroup,
    start: i64,
    end: i64,
) -> Result<Vec<(i64, i64, MarketGroup)>> {
    let mut events = BTreeMap::<i64, Vec<(Venue, i32)>>::new();
    for r in used {
        if !peers.iter().any(|v| Some(v.id()) == r.target.as_deref())
            || r.to <= start
            || r.from >= end
        {
            continue;
        }
        let source = r.exchange.parse::<Venue>()?;
        events
            .entry(r.from.max(start))
            .or_default()
            .push((source, 1));
        events.entry(r.to.min(end)).or_default().push((source, -1));
    }
    events.entry(end).or_default();
    let mut active = BTreeMap::<Venue, i32>::new();
    let mut windows: Vec<(i64, i64, MarketGroup)> = Vec::new();
    let mut cursor = start;
    for (at, changes) in events {
        if cursor < at {
            let omit: MarketGroup = peers.iter().chain(active.keys()).copied().collect();
            if let Some((_, hi, prior)) = windows.last_mut()
                && *prior == omit
            {
                *hi = at;
            } else {
                windows.push((cursor, at, omit));
            }
            cursor = at;
        }
        for (source, delta) in changes {
            let count = active.entry(source).or_default();
            *count += delta;
            if *count == 0 {
                active.remove(&source);
            }
        }
    }
    Ok(windows)
}

pub(crate) async fn load(
    group: &Resolved,
    symbol: &str,
    step: u32,
    start: i64,
    end: i64,
    mut research: Option<History<'_>>,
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
    let mut used = Vec::<Replacement>::new();
    for venue in group.candles() {
        let rows = Box::pin(async {
            let inst = Source::Public.instrument(venue.id(), symbol).await?;
            if let Some((cache, changes)) = research.as_mut() {
                let peers = peers(group, venue);
                let mut changes_for_venue = Vec::new();
                let mut rows = Vec::new();
                for (mut cursor, stop, omit) in allocations(&used, &peers, start, end)? {
                    let cache = cache.excluding(&omit);
                    while cursor < stop {
                        let hi = super::history::next_month(cursor)?.min(stop);
                        rows.extend(
                            cache
                                .bars(&inst, step, cursor, hi, &mut changes_for_venue)
                                .await?
                                .0,
                        );
                        cursor = hi;
                    }
                }
                used.extend(changes_for_venue.iter().cloned());
                changes.extend(changes_for_venue);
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
    cache: Option<History<'_>>,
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
    #[test]
    fn overlapping_gaps_advance_priority_only_while_a_donor_is_busy() -> Result<()> {
        let group = Resolved {
            price: [Gate, Okx].into(),
            volume: [Binance].into(),
            open_interest: [Bitget].into(),
        };
        let booked = |target: &str, from, to| Replacement {
            target: Some(target.into()),
            exchange: "binance".into(),
            from,
            to,
            step: 60,
            rows: 1,
            symbol: "ETH_USDT".into(),
            spot: false,
            aggregation: None,
        };
        let runs = allocations(
            &[booked("gate", 60, 120), booked("gate", 120, 180)],
            &peers(&group, Okx),
            0,
            240,
        )?;
        let policy = crate::market::sources::Backfill::from_profile(
            &serde_json::json!({"backfill_exchanges":["binance","gate","bitget"]}),
        )?;
        let actual = runs
            .into_iter()
            .map(|(lo, hi, omit)| (lo, hi, policy.excluding(&omit).candidates("okx", 60)))
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            vec![
                (0, 60, vec![Binance, Bitget]),
                (60, 180, vec![Bitget]),
                (180, 240, vec![Binance, Bitget])
            ]
        );
        assert_eq!(
            allocations(&[booked("gate", 60, 120)], &peers(&group, Binance), 0, 240)?,
            vec![(0, 240, MarketGroup::new())]
        );
        Ok(())
    }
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
