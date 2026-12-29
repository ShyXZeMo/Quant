//! Promote a previously substituted price only when the requested venue
//! has published that very close. Snapshots of submitted jobs never pass here.
use super::{BTreeMap, Bar, Block, Result, ensure, slot};
use crate::workbench::history::{month_start, next_month};
use std::ops::Range;

pub(super) async fn refresh<F: Future<Output = Result<Vec<Bar>>>>(
    blocks: &mut BTreeMap<i64, Block>,
    step: u32,
    spot: bool,
    range: Range<i64>,
    now: i64,
    mut load: impl FnMut(i64, i64) -> F,
) -> Result<Vec<Bar>> {
    let until = range.end.min(month_start(now)?);
    let mut intervals = BTreeMap::<i64, Range<i64>>::new();
    for r in blocks.values().flat_map(|b| &b.origins) {
        let from = r.from.max(range.start);
        let to = r.to.min(until);
        ensure!(r.spot == spot, "缓存行情类型不匹配");
        if from < to {
            // All blocks are at most one UTC hour.
            intervals
                .entry(month_start(from)?)
                .and_modify(|v| {
                    v.start = v.start.min(from);
                    v.end = v.end.max(to);
                })
                .or_insert(from..to);
        }
    }
    let mut published = Vec::new();
    for (month, window) in intervals {
        ensure!(window.end <= next_month(month)?, "缓存补源区间跨月");
        // This is a refresh of usable data. An unavailable month leaves the
        // verified substitution and its disclosure intact.
        let Ok(rows) = load(window.start, window.end).await else {
            continue;
        };
        let mut last = window.start;
        for row in rows {
            row.validate(step)?;
            ensure!(row.ts > last && row.ts <= window.end, "月档补源时间无效");
            last = row.ts;
            if blocks
                .get(&slot(&row))
                .is_some_and(|b| b.substituted(row.ts))
            {
                published.push(row);
            }
        }
    }
    for group in published.chunk_by(|l, r| slot(l) == slot(r)) {
        if let Some(block) = blocks.get_mut(&slot(&group[0])) {
            block.insert(group, &[], step);
        }
    }
    Ok(published)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{market::archive::Replacement, workbench::replay::parse};

    fn bar(ts: i64, price: f64) -> Bar {
        Bar {
            ts,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 1.,
            ..Bar::default()
        }
    }

    #[tokio::test]
    async fn promote_only_available_substitutes_and_keep_both_sides_of_a_gap() -> Result<()> {
        let t = parse("2026-11-29")?;
        let old = Block {
            rows: (1..=6).map(|i| bar(t + i * 10, 10.)).collect(),
            origins: vec![Replacement {
                target: None,
                from: t + 10,
                to: t + 60,
                rows: 5,
                step: 10,
                symbol: "ETH_USDT".into(),
                exchange: "okx".into(),
                spot: false,
                aggregation: Some(crate::market::archive::Aggregation::ActiveSeconds),
            }],
        };
        let mut blocks = BTreeMap::from([(t, old.clone())]);
        assert!(
            refresh(&mut blocks, 10, false, t..t + 60, t + 300, |_, _| async {
                panic!("still open")
            })
            .await?
            .is_empty()
        );
        let now = parse("2026-12-01")?;
        assert!(
            refresh(&mut blocks, 10, false, t..t + 60, now, |_, _| async {
                anyhow::bail!("pending")
            })
            .await?
            .is_empty()
        );
        assert_eq!(blocks[&t].origins, old.origins);
        assert!(
            refresh(&mut blocks, 10, true, t..t + 60, now, |_, _| async {
                panic!("never load a spot file into a perpetual block")
            })
            .await
            .is_err()
        );
        let rows = refresh(
            &mut blocks,
            10,
            false,
            t..t + 50,
            now,
            |lo, hi| async move {
                assert_eq!((lo, hi), (t + 10, t + 50));
                Ok(vec![bar(t + 30, 30.), bar(t + 40, 40.)])
            },
        )
        .await?;
        let b = &blocks[&t];
        assert_eq!(rows.len(), 2);
        assert_eq!(
            b.rows.iter().map(|b| b.close).collect::<Vec<_>>(),
            [10., 10., 30., 40., 10., 10.]
        );
        assert_eq!(
            b.origins
                .iter()
                .map(|r| (r.from - t, r.to - t, r.rows))
                .collect::<Vec<_>>(),
            [(10, 20, 1), (40, 60, 2)]
        );
        for (a, other) in [(&old, b), (b, &old)] {
            let mut joined = a.clone();
            joined.insert(&other.rows, &other.origins, 10);
            joined.insert(&[bar(t + 10, 50.)], &[], 10);
            assert_eq!(joined.rows, b.rows);
            assert_eq!(joined.origins, b.origins);
        }
        Ok(())
    }
}
