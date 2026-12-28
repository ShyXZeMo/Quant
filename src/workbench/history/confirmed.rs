//! Resolve short missing Gate candles from official archives or recent prints.
//! An empty response alone is never proof of an interval without trades.
use super::quotes;
use crate::{
    domain::{Bar, Instrument},
    exchange::{
        public::history::{Page, Window, gate},
        venue::Venue,
    },
};
use anyhow::{Result, ensure};

pub(super) fn empty(ts: i64, price: f64) -> Bar {
    Bar {
        ts,
        open: price,
        high: price,
        low: price,
        close: price,
        liquidity_lots: Some(0),
        ..Default::default()
    }
}

fn recover(page: Page, left: Bar, right: Bar, size: f64) -> Option<Vec<Bar>> {
    let start = left.ts;
    let end = right.ts - 10;
    let rows = page.rows;
    let lo = rows.partition_point(|p| p.0 < start * 1000);
    let hi = rows.partition_point(|p| p.0 < end * 1000);
    if page.truncated
        || lo == 0
        || hi == rows.len()
        || rows[lo - 1].1 != left.close
        || rows[hi].1 != right.open
    {
        return None;
    }
    for pair in rows[lo - 1..=hi].windows(2) {
        if pair[0].3.parse::<u64>().ok()?.checked_add(1)? != pair[1].3.parse::<u64>().ok()? {
            return None;
        }
    }
    let mut out = vec![];
    let mut first = lo;
    let mut prior = left.close;
    for ts in (start + 10..=end).step_by(10) {
        let mut b = empty(ts, prior);
        while first < hi && rows[first].0 < ts * 1000 {
            let (_, price, amount, _) = rows[first];
            if b.liquidity_lots.is_some() {
                b.open = price;
                b.high = price;
                b.low = price;
                b.liquidity_lots = None;
            }
            b.high = b.high.max(price);
            b.low = b.low.min(price);
            b.close = price;
            b.volume += amount.abs() * size;
            first += 1;
        }
        b.validate(10).ok()?;
        out.push(b);
        prior = b.close;
    }
    Some(out)
}

/// Called only during historical ingestion. Larger gaps and ambiguous pages
/// remain gaps. A downstream research policy may then try another venue.
pub(in crate::workbench) async fn short_gaps(inst: &Instrument, rows: &mut Vec<Bar>) -> Result<()> {
    ensure!(inst.exchange == "gate", "成交补读平台不匹配");
    let mut extra = vec![];
    let mut failures = 0;
    for pair in rows.windows(2) {
        let span = pair[1].ts - pair[0].ts;
        if !(20..=230).contains(&span)
            || span % 10 != 0
            || gate::archive_only(pair[0].ts - 10, chrono::Utc::now().timestamp())
        {
            continue;
        }
        let radius = (span + 10) / 2;
        let page = Window::new(Venue::Gate, &inst.symbol, pair[0].ts - 10 + radius, radius)?;
        let bytes = match quotes::fetch(page.url(), 3600).await {
            Ok(bytes) => {
                failures = 0;
                bytes
            }
            Err(e) if quotes::temporary(&e) || quotes::missing(&e) => {
                failures += 1;
                if failures >= 2 {
                    break;
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        if let Some(recovered) = recover(page.decode(&bytes)?, pair[0], pair[1], inst.contract_size)
        {
            extra.extend(recovered);
        }
    }
    if !extra.is_empty() {
        rows.extend(extra);
        rows.sort_unstable_by_key(|b| b.ts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bar(ts: i64) -> Bar {
        Bar {
            ts,
            open: 100.,
            close: 100.,
            high: 100.,
            low: 100.,
            volume: 1.,
            ..Default::default()
        }
    }
    #[test]
    fn require_both_sides_and_adjacent_trade_ids() {
        let left = bar(1000);
        let right = bar(1030);
        let check = |ids: &[(i64, u64)], truncated| {
            recover(
                Page {
                    truncated,
                    rows: ids
                        .iter()
                        .map(|&(ms, id)| (ms, 100., -2., id.to_string()))
                        .collect(),
                },
                left,
                right,
                0.5,
            )
        };
        let pair = [(999999, 100), (1020000, 101)];
        let rows = check(&pair, false).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|b| b.liquidity_lots == Some(0) && b.volume == 0.)
        );
        assert!(check(&[], false).is_none());
        assert!(check(&pair[1..], false).is_none());
        assert!(check(&pair, true).is_none());
        assert!(check(&[(999999, 100), (1020000, 102)], false).is_none());
        let rows = check(&[(999999, 100), (1010000, 101), (1020000, 102)], false).unwrap();
        assert_eq!(rows[0].volume, 0.);
        assert_eq!(rows[1].volume, 1.);
        assert_eq!(rows[1].liquidity_lots, None);
    }
}
