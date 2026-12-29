use super::*;
use crate::{
    storage::Store,
    workbench::{replay::parse, tape::Source},
};
use flate2::{Compression, write::GzEncoder};
use std::io::Write;

fn zip(raw: &str) -> Result<Vec<u8>> {
    let mut out = GzEncoder::new(Vec::new(), Compression::fast());
    out.write_all(raw.as_bytes())?;
    Ok(out.finish()?)
}

#[test]
fn signed_sizes_and_no_trade_windows_cross_hour_without_backdating() -> Result<()> {
    let raw =
        zip("7191.3,44,10,3\n7192.6,45,9,-2\n7211.5,46,17,-8\n7230.4,48,8,1\n7245.8,49,3,9\n")?;
    let hours = fold(&raw[..], 3600, 10800, 10, 0.5)?.blocks;
    assert_eq!(hours.len(), 2);
    let first = unpack(&hours[&3600], 3600, 10)?;
    assert_eq!(first.len(), 1);
    let (b, at) = first[0];
    assert_eq!((at, b.open, b.close, b.volume), (7191.3, 10., 9., 2.5));
    let second = unpack(&hours[&7200], 7200, 10)?;
    assert_eq!(second[0], (confirmed::empty(7210, 9.), 7210.));
    // 46 -> 48 cannot certify either adjacent bar or an empty slot.
    assert_eq!(second[1].0.ts, 7250);
    assert_eq!(second.len(), 2);
    assert!(fold(&raw[..raw.len() - 2], 3600, 10800, 10, 0.5).is_err());
    let mut broken = raw.clone();
    broken[raw.len() - 8] ^= 1;
    assert!(fold(&broken[..], 3600, 10800, 10, 0.5).is_err());
    for invalid in [
        "7190,1,20,-5\n7189,2,20,10",
        "7190,1,3,1\n7191,1,2,1",
        "7190,1,NaN,2",
        "7190,1,10,0",
        "10800,17,45,1",
    ] {
        assert!(fold(&zip(invalid)?[..], 3600, 10800, 10, 0.5).is_err());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "reads Gate public archives, including a large compressed month"]
async fn gate_december_official_month() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let cache = Cache::workspace(&db, "gate-month").await?;
    let mut inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    inst.contract_size = 0.01;
    let at = parse("2025-12-27T17:30:40")?;
    let mut origins = vec![];
    let start = parse("2025-12-01")?;
    let end = parse("2026-01-01")?;
    let candles = history::archive(&inst, 10, start, end, true).await?;
    assert_eq!(candles.len(), 267641);
    eprintln!("Verified official candles, starting segmented download");
    let (rows, hits) = cache
        .bars(&inst, 10, at - 10, at + 20, &mut origins)
        .await?;
    assert_eq!(hits, 0);
    assert!(origins.is_empty());
    assert_eq!(rows[1], confirmed::empty(at + 10, 2924.96));
    // Gate's 10 s and 1 m klines both omit 4356 trades during this
    // sharp move. Never infer an empty interval from their sum.
    let gap = 1_765_117_510;
    let (bars, _) = cache
        .bars(&inst, 10, gap - 10, gap + 20, &mut origins)
        .await?;
    assert!(origins.is_empty());
    assert_eq!(bars[0].close, 2970.46);
    assert_eq!(bars[1].ts, gap + 10);
    assert_eq!(
        (
            bars[1].open,
            bars[1].high,
            bars[1].low,
            bars[1].close,
            bars[1].volume
        ),
        (2970.64, 2971.75, 2938.22, 2943.65, 637078. * 0.01)
    );
    assert_eq!(bars[2].high, 2946.39);
    let prints = cache.gate_trades(&inst, 10, start, end).await?;
    assert_eq!(prints.len(), 267840);
    assert_eq!(
        prints
            .iter()
            .filter(|(b, _)| b.liquidity_lots == Some(0))
            .count(),
        198
    );
    let block = cache
        .chart_archive(
            &inst,
            10,
            gap - 10,
            gap + 290,
            candles
                .iter()
                .filter(|b| b.ts > gap - 10 && b.ts <= gap + 290)
                .copied()
                .collect(),
        )
        .await?;
    assert_eq!(block[0], (bars[0], None));
    assert_eq!(block[1], (bars[1], Some(1765117510.009691)));
    assert!(
        cache
            .verified_aggregates(&inst, gap - 10, gap + 290)
            .await?
            .is_empty()
    );
    let window =
        history::research::research_bars(&cache, &inst, 10, start, end, &mut origins).await?;
    assert!(origins.is_empty());
    assert_eq!(window.len(), 267840);
    for k in &candles {
        assert_eq!(window[((k.ts - start) / 10 - 1) as usize], *k);
    }
    for (i, (b, _)) in prints.iter().enumerate() {
        if candles.binary_search_by_key(&b.ts, |v| v.ts).is_err() {
            assert_eq!(window[i], *b);
        }
    }
    let again = cache.gate_trades(&inst, 10, at - 10, at + 20).await?;
    assert_eq!(again[1], (rows[1], (at + 10) as f64));
    // Revisit an existing substituted interval for which Gate still has no
    // candle. Its monthly trades, and only those, can promote it to native.
    let &(native, _) = prints
        .iter()
        .find(|(bar, _)| bar.ts < gap && candles.binary_search_by_key(&bar.ts, |b| b.ts).is_err())
        .unwrap();
    let t = native.ts;
    let replacement = crate::market::archive::Replacement {
        target: None,
        exchange: "okx".into(),
        symbol: inst.symbol.clone(),
        step: 10,
        from: t - 10,
        to: t,
        rows: 1,
        spot: false,
        aggregation: Some(crate::market::archive::Aggregation::ActiveSeconds),
    };
    let key = fingerprint(&("research-v1", &inst, 10_u32))?;
    cache
        .save(
            &key,
            &inst,
            10,
            &[confirmed::empty(t, 111.)],
            &[replacement],
        )
        .await?;
    assert!(cache.native(&inst, 10, t - 10, t).await?.is_none());
    let (promoted, _) = cache.bars(&inst, 10, t - 10, t, &mut origins).await?;
    assert!(origins.is_empty());
    assert_eq!(promoted, [native]);
    assert_eq!(cache.native(&inst, 10, t - 10, t).await?.unwrap(), promoted);
    let mut transfer = vec![];
    let detail = cache
        .gate_details(&inst.symbol, at, |_, a, b| transfer.push((a, b)))
        .await?;
    assert_eq!(transfer.len(), 1);
    assert_eq!(transfer[0].0, transfer[0].1);
    assert_eq!(detail["complete"], true);
    let trades = detail["rows"].as_array().unwrap();
    let i = trades.iter().position(|row| row[3] == "660460329").unwrap();
    assert_eq!(trades[i][0], 1766856637391_i64);
    assert_eq!(trades[i][1], 2924.96);
    assert_eq!(trades[i + 1][3], "660460330");
    assert_eq!(trades[i + 1][0], 1766856656228_i64);
    Ok(())
}

#[test]
fn repeated_prints_across_a_second_keep_first_time_and_do_not_hide_gaps() -> Result<()> {
    // A replay in the March 2026 ETH monthly file crosses a second
    // boundary. New IDs advance while older ones are still repeated.
    let raw = zip(concat!(
        "7199.999780,507,2050.97,200\n",
        "7199.999780,507,2050.97,200\n",
        "7200.000103,508,2050.96,-18.8\n",
        "7200.000277,509,2050.97,1065.1\n",
        "7200.000514,507,2050.97,200\n",
        "7200.000720,508,2050.96,-18.8\n",
        "7200.000952,510,2050.96,-15\n",
        "7200.000970,509,2050.97,1065.1\n",
    ))?;
    let mut prints = Vec::new();
    let edges = rollup::visit(&raw[..], 3600, 10800, |trade, reversed, contiguous| {
        assert!(!reversed && contiguous);
        prints.push((trade.id, trade.at, trade.size));
        Ok(())
    })?;
    assert_eq!((edges[0].id, edges[1].id), (507, 510));
    assert_eq!(prints.len(), 4);
    assert_eq!(prints[0], (507, 7199.999780, 200.));
    assert_eq!(prints[1], (508, 7200.000103, -18.8));
    let hours = fold(&raw[..], 3600, 10800, 1, 1.)?.blocks;
    let old = unpack(&hours[&3600], 3600, 1)?;
    let new = unpack(&hours[&7200], 7200, 1)?;
    assert_eq!((old.len(), new.len()), (1, 1));
    assert_eq!(old[0].0.volume, 200.);
    assert_eq!(new[0].1, 7200.000103);
    assert!((new[0].0.volume - 1098.9).abs() < 1e-8);
    let gap = zip("7199.9,1,20,2\n7200.1,3,18,-2\n7200.2,1,20,2\n")?;
    let hours = fold(&gap[..], 3600, 10800, 1, 1.)?.blocks;
    assert!(unpack(&hours[&3600], 3600, 1)?.is_empty());
    assert!(unpack(&hours[&7200], 7200, 1)?.is_empty());
    Ok(())
}

#[test]
fn repeated_id_conflicts_and_out_of_order_unique_records_fail_closed() -> Result<()> {
    for tail in [
        "7190.2,7,19,-5", // different price
        "7190.2,7,20,5",  // opposite side
        "7190.2,7,20,-6", // different quantity
        "7191.1,7,20,-5", // cannot match an arbitrarily late ID
        "7190.2,8,20,-5", // out-of-order unique ID
        "7190.2,0,20,-5",
    ] {
        let raw = zip(&format!("7190,7,20,-5\n7190.1,9,20,-5\n{tail}"))?;
        assert!(fold(&raw[..], 3600, 10800, 10, 1.).is_err(), "{tail}");
    }
    Ok(())
}

#[test]
fn newest_first_legacy_trades_preserve_opening_times_and_price_order() -> Result<()> {
    let asc = "7179.1,7,101,-10\n7189.4,8,82,30\n7220.01,9,92.2,-4\n7220.01,10,93,2\n";
    let desc = "7220.01, 10, 93, 2\n7220.01, 9, 92.2, -4\n7189.4, 8, 82, 30\n7179.1, 7, 101, -10\n";
    let fold_file = |s: &str| fold(&zip(s)?[..], 3600, 10800, 10, 0.01);
    let a = fold_file(asc)?;
    let b = fold_file(desc)?;
    assert_eq!(a.blocks, b.blocks);
    assert_eq!((b.edges[0].id, b.edges[1].id), (7, 10));
    let group = unpack(&a.blocks[&7200], 7200, 10)?;
    assert_eq!(group[0].0, confirmed::empty(7210, 82.));
    let larger = coarser(group, 10, 30);
    assert_eq!(larger.len(), 1);
    let (row, first) = larger[0];
    assert_eq!(
        (row.open, row.close, row.volume, first),
        (92.2, 93., 0.06, 7220.01)
    );
    Ok(())
}

#[test]
fn boundary_requires_the_other_month_and_adjacent_ids() {
    let last = Edge {
        at: 7171,
        id: 5,
        price: 98.,
    };
    let next = Edge {
        at: 7221,
        id: 6,
        price: 102.,
    };
    let mut samples = vec![];
    join_quiet(&mut samples, last, Edge { id: 7, ..next }, 10, 7200, 7300);
    assert!(samples.is_empty());
    join_quiet(&mut samples, last, next, 10, 7200, 7300);
    assert_eq!(
        samples,
        vec![
            (confirmed::empty(7210, 98.), 7210.),
            (confirmed::empty(7220, 98.), 7220.)
        ]
    );
    join_quiet(&mut samples, last, next, 10, 7140, 7200);
    assert_eq!(samples[3].0, confirmed::empty(7200, 98.));
}

#[tokio::test]
#[ignore = "reads original Gate ETH legacy public downloads"]
async fn legacy_descending_months_and_adjacent_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let cache = Cache::workspace(&db, "gate-legacy").await?;
    let mut inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    inst.contract_size = 0.01;
    let t = parse("2019-12-01")?;
    let rows = cache.gate_trades(&inst, 10, t, t + 300).await?;
    assert_eq!(rows[0].0.ts, t + 10);
    assert_eq!(rows[0].0.open, 151.);
    assert_eq!(rows[0].1, 1575158402.988329);
    let last = parse("2020-01-01")?;
    let ends = cache.gate_trades(&inst, 10, last - 90, last).await?;
    // The December file ends at 116158 and January begins at 116160.
    // The missing trade cannot certify the final eight empty buckets.
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].0.ts, last - 80);
    assert_eq!(ends[0].0.close, 128.95);
    let t = parse("2020-08-01")?;
    // July 2067478 -> August 2067479 does certify the first empty bar.
    let bars = cache.gate_trades(&inst, 10, t, t + 300).await?;
    assert_eq!(bars.len(), 30);
    assert_eq!(bars[0].0.liquidity_lots, Some(0));
    assert_eq!(bars[1].1, 1596240013.34614);
    let minute = cache.gate_trades(&inst, 60, t, t + 300).await?;
    assert_eq!(minute.len(), 5);
    assert_eq!(minute[0].1, bars[1].1);
    assert_eq!(minute[0].0.open, 346.4);
    Ok(())
}
