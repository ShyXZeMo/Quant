use super::*;
use crate::{
    exchange::public::Feed,
    market::archive as store,
    workbench::{replay::parse, tape::Source},
};
use serde_json::json;

fn bar(ts: i64, price: f64) -> Bar {
    Bar {
        ts,
        open: price,
        high: price,
        low: price,
        close: price,
        volume: 2.,
        ..Default::default()
    }
}

fn gate_error(status: u16) -> anyhow::Error {
    let reply: reqwest::Response = axum::http::Response::builder()
        .status(status)
        .body(String::new())
        .unwrap()
        .into();
    reply.error_for_status().unwrap_err().into()
}

#[tokio::test]
async fn december_gate_404_repairs_only_missing_times_and_records_provenance() -> Result<()> {
    let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    let day = parse("2026-12-01")?;
    let period = Window {
        start: day - 60,
        end: day + DAY + 60,
        step: 60,
    };
    let mut native = vec![bar(day, 2400.)];
    native.extend(available(Err(
        gate_error(404).context("ETH_USDT 的 20261201 公开归档尚不可用")
    ))?);
    native.push(bar(day + DAY + 60, 2450.));
    let (rows, changes) = repair(&inst, period, native, |venue, gap| async move {
        assert_eq!(venue, Venue::Binance);
        assert_eq!((gap.start, gap.end, gap.step), (day, day + DAY, 60));
        Ok((1..=1440).map(|k| bar(day + k * 60, 2420.)).collect())
    })
    .await?;
    assert_eq!(rows.len(), 1442);
    assert_eq!(rows[0].close, 2400.);
    assert_eq!(rows[1441].close, 2450.);
    assert!(rows[1..1441].iter().all(|b| b.close == 2420.));
    assert_eq!(
        changes,
        vec![Replacement {
            spot: false,
            exchange: "binance".into(),
            symbol: inst.symbol.clone(),
            from: day,
            to: day + DAY,
            step: 60,
            rows: 1440
        }]
    );
    let tmp = tempfile::tempdir()?;
    let mut writer = store::Writer::new(tmp.path(), &inst, 60)?;
    writer.extend(rows.iter().copied().map(Ok))?;
    let meta = writer.finish_with_replacements(changes.clone())?;
    assert_eq!(meta.instrument, inst);
    let reopened = store::inspect(tmp.path(), &meta.id)?;
    assert_eq!(reopened.replacements, changes);
    assert_eq!(
        store::open(tmp.path(), &reopened)?.collect::<Result<Vec<_>>>()?,
        rows
    );
    assert_eq!(changes[0].clipped(day + 60, day + 240).unwrap().rows, 3);
    assert!(changes[0].clipped(day + DAY, period.end).is_none());
    // Identical numeric input in a later native fetch must not falsely
    // attribute this new job to the previous source.
    let clean = store::create(tmp.path(), &inst, 60, rows.into_iter().map(Ok))?;
    assert_eq!(clean.id, meta.id);
    assert!(clean.replacements.is_empty());
    Ok(())
}

#[tokio::test]
async fn sparse_pages_can_use_multiple_venues_without_replacing_available_bars() -> Result<()> {
    let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    let t = parse("2026-12-01")?;
    let window = Window {
        start: t,
        end: t + 300,
        step: 60,
    };
    let original = vec![bar(t + 120, 15.), bar(t + 300, 16.)];
    let (bars, segments) = repair(&inst, window, original, |venue, part| async move {
        match venue {
            Venue::Binance => Ok(vec![bar(part.start + 60, 11.)]),
            Venue::Okx => {
                assert_eq!((part.start, part.end), (t + 180, t + 240));
                Ok(vec![bar(t + 240, 12.)])
            }
            _ => panic!("unnecessary donor"),
        }
    })
    .await?;
    assert_eq!(
        bars.iter().map(|b| b.close).collect::<Vec<_>>(),
        [11., 15., 11., 12., 16.]
    );
    assert_eq!(
        segments
            .iter()
            .map(|s| s.exchange.as_str())
            .collect::<Vec<_>>(),
        ["binance", "binance", "okx"]
    );
    let (_, unchanged) = repair(&inst, window, bars, |_, _| async {
        panic!("complete tapes must stay native")
    })
    .await?;
    assert!(unchanged.is_empty());
    Ok(())
}

#[tokio::test]
async fn unsupported_gaps_are_reported_without_interpolation_or_downsampling_minutes() -> Result<()>
{
    let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    let start = parse("2026-12-01")?;
    let window = Window {
        start,
        end: start + 20,
        step: 10,
    };
    let err = repair(
        &inst,
        window,
        vec![bar(start + 10, 11.)],
        |venue, part| async move {
            assert!(matches!(venue, Venue::Binance | Venue::Okx));
            assert_eq!((part.start, part.end), (start + 10, start + 20));
            Ok(vec![])
        },
    )
    .await
    .unwrap_err()
    .to_string();
    for text in [
        "2026-12-01 00:00:10",
        "00:00:20 UTC",
        "10 秒",
        "gate",
        "okx",
    ] {
        assert!(err.contains(text));
    }
    assert!(available(Err(gate_error(403))).is_err());
    assert!(available(Err(anyhow::anyhow!("bad CSV"))).is_err());
    assert!(
        window
            .gaps(&[bar(start + 10, 2.), bar(start + 10, 3.)])
            .is_err()
    );
    assert!(
        window
            .gaps(&[bar(start + 20, 2.), bar(start + 10, 3.)])
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn one_second_aggregation_requires_ten_confirmed_rows_and_uses_base_volume() -> Result<()> {
    let start = parse("2026-12-01")?;
    let inst = Source::Sample.instrument("okx", "ETH_USDT").await?;
    let feed = Feed::history(&inst, 1)?;
    assert!(feed.url(start, start + 20).contains("bar=1s"));
    let quotes = (0..20)
        .rev()
        .map(|k| {
            let closed = if k == 15 { "0" } else { "1" };
            json!([
                ((start + k) * 1000).to_string(),
                "100",
                "104",
                "98",
                "101",
                "20",
                "2",
                "200",
                closed
            ])
        })
        .collect::<Vec<_>>();
    let seconds = feed.decode(
        &serde_json::to_vec(&json!({"code":"0","data":quotes}))?,
        start,
        start + 20,
    )?;
    let result = tape::aggregate(seconds, 1, 10, start, start + 20);
    assert_eq!(result.len(), 1);
    assert_eq!((result[0].ts, result[0].volume), (start + 10, 20.));
    let bitget = Source::Sample.instrument("bitget", "ETH_USDT").await?;
    let feed = Feed::history(&bitget, 60)?;
    assert!(feed.url(start, start + 60).contains("/history-candles?"));
    assert!(feed.page_size() <= 100);
    assert!(
        Feed::new(&bitget, 60)?
            .url(start, start + 60)
            .contains("/market/candles?")
    );
    Ok(())
}

#[test]
fn bitget_archive_and_live_tail_split_on_exact_boundaries() {
    for step in [60, 300] {
        let start = 1_800_000_000;
        let end = start + 3600;
        let w = Window { start, end, step };
        let prior = if step == 60 { 120 } else { 300 };
        assert_eq!(w.archived_until(end + 4), end - prior);
        assert_eq!(w.archived_until(end + 120), end);
        let last = Window {
            start: end - i64::from(step),
            ..w
        };
        assert_eq!(last.archived_until(end), last.start);
    }
}

#[tokio::test]
async fn september_timeout_uses_daily_then_repairs_only_the_remaining_holes() -> Result<()> {
    let start = parse("2026-09-01")?;
    let now = parse("2026-12-23")?;
    let period = Window {
        start,
        end: start + 30 * DAY,
        step: 60,
    };
    let mut calls = 0;
    let rows = period
        .archived(now, |a, b, monthly| {
            calls += 1;
            std::future::ready(if monthly {
                assert_eq!((a, b), (start, start + 30 * DAY));
                Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
            } else if a == start + 12 * DAY {
                Err(gate_error(504))
            } else {
                Ok((1..=1440).map(|i| bar(a + i * 60, 10.)).collect())
            })
        })
        .await?;
    assert_eq!(calls, 31);
    let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    let (bars, origins) = repair(&inst, period, rows, |venue, gap| async move {
        assert_eq!(venue, Venue::Binance);
        assert_eq!((gap.start, gap.end), (start + 12 * DAY, start + 13 * DAY));
        Ok((1..=1440).map(|i| bar(gap.start + i * 60, 20.)).collect())
    })
    .await?;
    assert_eq!(bars.len(), 43200);
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0].rows, 1440);
    assert_eq!(bars[0].close, 10.);
    assert_eq!(bars[12 * 1440].close, 20.);
    assert_eq!(bars[13 * 1440].close, 10.);
    Ok(())
}

#[tokio::test]
async fn an_archive_outage_does_not_retry_every_day_or_ignore_a_ban() -> Result<()> {
    let start = parse("2026-09-01")?;
    let now = parse("2026-12-23")?;
    let period = Window {
        start,
        end: start + 30 * DAY,
        step: 60,
    };
    let mut calls = 0;
    let rows = period
        .archived(now, |_, _, _| {
            calls += 1;
            std::future::ready(Err(gate_error(503)))
        })
        .await?;
    assert_eq!(calls, 3);
    assert!(rows.is_empty());
    for status in [401, 403, 418, 429] {
        assert!(
            period
                .archived(now, |_, _, _| std::future::ready(Err(gate_error(status))))
                .await
                .is_err()
        );
    }
    let short = Window {
        end: start + 3600,
        ..period
    };
    let rows = short
        .archived(now, |_, _, monthly| {
            std::future::ready(if monthly {
                Ok((1..=60).map(|i| bar(start + i * 60, 11.)).collect())
            } else {
                Err(gate_error(502))
            })
        })
        .await?;
    assert_eq!(rows.len(), 60);
    Ok(())
}

#[tokio::test]
async fn short_second_gaps_can_still_use_one_verified_day_if_the_other_source_is_partial()
-> Result<()> {
    let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
    let t = parse("2023-12-01")?;
    let w = Window {
        start: t,
        end: t + 50,
        step: 10,
    };
    let mut requests = vec![];
    let (bars, origins) = repair(&inst, w, vec![bar(t + 30, 150.)], |v, part| {
        requests.push((v, part.start, part.end));
        std::future::ready(Ok(match v {
            Venue::Okx if part.start == t => vec![bar(t + 10, 101.)],
            Venue::Okx => vec![bar(t + 50, 99.)],
            Venue::Binance => vec![bar(t + 20, 102.), bar(t + 30, 1.), bar(t + 40, 98.)],
            _ => panic!("unexpected source"),
        }))
    })
    .await?;
    assert_eq!(
        requests,
        [
            (Venue::Okx, t, t + 20),
            (Venue::Okx, t + 30, t + 50),
            (Venue::Binance, t + 10, t + 40)
        ]
    );
    assert_eq!(
        bars.iter().map(|b| b.close).collect::<Vec<_>>(),
        [101., 102., 150., 98., 99.]
    );
    assert_eq!(origins.len(), 4);
    assert!(origins.iter().all(|r| r.rows == 1 && r.to != t + 30));
    Ok(())
}
