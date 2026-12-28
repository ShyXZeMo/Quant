//! Gate publishes daily and monthly archives outside the REST candle window.
//! Do not interpolate absent candles. The chart can show a gap, whereas a
//! backtest must provide a complete tape or explain which instant is missing.
pub(super) mod cache;
pub(super) mod confirmed;
pub(super) mod research;
use super::quotes;
use crate::domain::{Bar, Instrument};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, Months, Utc};
use flate2::read::MultiGzDecoder;
use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn decode(body: &[u8], unit: f64, step: u32, from: i64, to: i64) -> Result<Vec<Bar>> {
    let limit = 48 * 1024 * 1024;
    let mut stream = BufReader::new(MultiGzDecoder::new(body).take(limit + 1));
    let mut bars = vec![];
    let mut row = String::with_capacity(96);
    loop {
        row.clear();
        if stream.by_ref().take(513).read_line(&mut row)? == 0 {
            break;
        }
        ensure!(row.len() <= 512, "归档行长度异常");
        let mut fields = row.trim_end().split(',');
        let start: i64 = fields.next().context("归档缺少时间")?.parse()?;
        if start < from || start >= to {
            continue;
        }
        let mut number =
            || -> Result<f64> { Ok(fields.next().context("归档列缺失")?.parse()?) };
        let bar = Bar {
            ts: start.checked_add(step as i64).context("归档日期无效")?,
            volume: number()? * unit,
            close: number()?,
            high: number()?,
            low: number()?,
            open: number()?,
            ..Default::default()
        };
        bar.validate(step)?;
        bars.push(bar)
    }
    ensure!(stream.into_inner().limit() > 0, "行情解压超过限制");
    Ok(bars)
}

fn date(t: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp(t, 0).context("行情时间无效")
}

pub(super) fn month_start(t: i64) -> Result<i64> {
    Ok(date(t / 86400 * 86400)?
        .with_day(1)
        .context("缺少月初日期")?
        .timestamp())
}

pub(super) fn next_month(t: i64) -> Result<i64> {
    Ok(date(month_start(t)?)?
        .checked_add_months(Months::new(1))
        .context("日期超出范围")?
        .timestamp())
}

// Gate publishes the previous month after UTC midnight. Give publication
// time to complete before rotating the cache identity. A fixed historical
// interval then stays stable, including in later calendar months.
pub(super) fn public_key(
    key: String,
    venue: &str,
    step: u32,
    from: i64,
    until: i64,
) -> Result<String> {
    let now = Utc::now().timestamp();
    let boundary = published_boundary(from, until, now)?;
    if venue == "gate" && boundary > from {
        // An old completed tape can still contain a cross-venue price which
        // the monthly trades now cover. Recheck only affected public ranges.
        let policy =
            if crate::exchange::public::history::gate::archive_only(from / 300 * 300 - 60, now) {
                "gate-month-trades-v2"
            } else {
                "gate-month-v1"
            };
        return crate::domain::fingerprint(&(policy, boundary, key));
    }
    if step < 60 {
        return crate::domain::fingerprint(&("individual-trades-v1", key));
    }
    Ok(key)
}

fn published_boundary(from: i64, until: i64, now: i64) -> Result<i64> {
    Ok(month_start(now - 6 * 3600)?.min(until).max(from))
}

async fn archive(
    inst: &Instrument,
    step: u32,
    from: i64,
    to: i64,
    monthly: bool,
) -> Result<Vec<Bar>> {
    gate_file(inst, step, from, to, monthly, false).await
}

pub(super) async fn spot_day(inst: &Instrument, from: i64, to: i64) -> Result<Vec<Bar>> {
    ensure!(
        inst.exchange == "gate"
            && quotes::symbol_ok(&inst.symbol)
            && from >= 1_514_764_800
            && from < to
            && from % 300 == 0
            && to % 300 == 0
            && from / 86400 == (to - 1) / 86400,
        "现货归档日期错误"
    );
    gate_file(inst, 300, from, to, false, true).await
}

async fn gate_file(
    inst: &Instrument,
    step: u32,
    from: i64,
    to: i64,
    monthly: bool,
    spot: bool,
) -> Result<Vec<Bar>> {
    let folder = match step {
        10 => "10s",
        60 => "1m",
        300 => "5m",
        _ => anyhow::bail!("需要 10 秒、1 分钟或 5 分钟归档"),
    };
    let stamp = date(from)?;
    let month = stamp.format("%Y%m");
    let day = stamp.format(if monthly { "%Y%m" } else { "%Y%m%d" });
    let business = if spot { "spot" } else { "futures_usdt" };
    let url = format!(
        "https://download.gatedata.org/{business}/candlesticks_{folder}/{month}/{}-{day}.csv.gz",
        inst.symbol
    );
    let bytes = quotes::fetch(url, 3600)
        .await
        .with_context(|| format!("读取 {} 的 {day} 公开归档失败", inst.symbol))?;
    let unit = if spot { 1. } else { inst.contract_size };
    tokio::task::spawn_blocking(move || {
        if monthly {
            month_slice(&bytes, unit, step, from, to)
        } else {
            decode(&bytes, unit, step, from, to)
        }
    })
    .await?
}

// The precision engine reads one day at a time. Decode a published
// month once, even for disjoint requests. Bound memory to one parsed
// file and follow the response cache's lifetime and revision exactly.
fn month_slice(bytes: &Arc<[u8]>, unit: f64, step: u32, from: i64, to: i64) -> Result<Vec<Bar>> {
    use std::sync::{Mutex, Weak};
    struct Parsed {
        file: Weak<[u8]>,
        unit: f64,
        step: u32,
        start: i64,
        rows: Vec<Bar>,
    }
    static LAST: Mutex<Option<Parsed>> = Mutex::new(None);
    let start = month_start(from)?;
    let end = next_month(from)?;
    ensure!(from < to && to <= end, "归档窗口跨月");
    let mut last = LAST.lock().map_err(|_| anyhow::anyhow!("月档缓存不可用"))?;
    let file = Arc::downgrade(bytes);
    if !last.as_ref().is_some_and(|p| {
        p.file.ptr_eq(&file) && p.unit == unit && p.step == step && p.start == start
    }) {
        let rows = decode(bytes, unit, step, start, end)?;
        ensure!(
            rows.windows(2).all(|pair| pair[0].ts < pair[1].ts),
            "月档时间重复或倒序"
        );
        *last = Some(Parsed {
            file,
            unit,
            step,
            start,
            rows,
        });
    }
    let rows = &last.as_ref().context("月档未加载")?.rows;
    let lo = rows.partition_point(|b| b.ts <= from);
    let hi = rows.partition_point(|b| b.ts <= to);
    Ok(rows[lo..hi].to_vec())
}

pub(super) async fn range(inst: &Instrument, step: u32, from: i64, to: i64) -> Result<Vec<Bar>> {
    ensure!(
        from >= 1_514_764_800
            && to >= from
            && to <= 253402300799
            && to - from <= 1_100_000 * i64::from(step),
        "行情区间过大，请缩短时间或导入归档"
    );
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let today = now / 86400 * 86400;
    let rest_since = (now / i64::from(step) - 9900) * i64::from(step);
    if inst.exchange != "gate" || from >= rest_since {
        return quotes::recent(inst, step, from, to).await;
    }
    let base = step.min(300);
    let mut cursor = from;
    let mut bars = Vec::new();
    while cursor < to {
        if cursor >= today || (cursor >= rest_since && step == base) {
            bars.extend(quotes::recent(inst, base, cursor, to).await?);
            break;
        }
        let day = cursor / 86400 * 86400;
        let next = next_month(day)?;
        let mut until = (day + 86400).min(to);
        let prefer_month = next <= today;
        let rows = if prefer_month {
            match archive(inst, base, cursor, next.min(to), true).await {
                Ok(rows) => {
                    until = next.min(to);
                    rows
                }
                Err(e) if quotes::missing(&e) || quotes::temporary(&e) => {
                    archive(inst, base, cursor, until, false).await?
                }
                Err(e) => return Err(e),
            }
        } else {
            match archive(inst, base, cursor, until, false).await {
                Ok(rows) => rows,
                Err(_) if cursor >= rest_since => quotes::recent(inst, base, cursor, until).await?,
                Err(e) => return Err(e),
            }
        };
        bars.extend(rows);
        cursor = until;
    }
    if base == step {
        Ok(bars)
    } else {
        Ok(super::tape::aggregate(bars, base, step, from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archived_ohlcv_order_and_closed_window() {
        use std::io::Write;
        let mut data = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        data.write_all(b"1800000000,12,101,103,99,100\n1800000060,9,102,105,99,101\n")
            .unwrap();
        let rows = decode(&data.finish().unwrap(), 0.01, 60, 1800000000, 1800000060).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].ts,
                rows[0].open,
                rows[0].close,
                rows[0].high,
                rows[0].volume
            ),
            (1800000060, 100., 101., 103., 0.12)
        );
    }

    #[test]
    fn partial_month_slices_track_the_file_unit_and_full_gzip_crc() -> Result<()> {
        use std::io::Write;
        let csv = |s: &str| -> Result<Arc<[u8]>> {
            let mut zip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            zip.write_all(s.as_bytes())?;
            Ok(Arc::from(zip.finish()?))
        };
        let t = 1_800_000_000;
        let file = csv(
            "1800000000,8,100,103,99,101\n1800000060,9,102,105,99,101\n1800000180,6,101,102,99,102\n",
        )?;
        assert_eq!(month_slice(&file, 0.5, 60, t, t + 60)?[0].volume, 4.);
        assert_eq!(month_slice(&file, 1., 60, t + 60, t + 180)?[0].volume, 9.);
        assert_eq!(month_slice(&file, 1., 60, t + 120, t + 240)?[0].ts, t + 240);
        let new = csv("1800000000,5,100,103,99,101\n")?;
        assert_eq!(month_slice(&new, 1., 60, t, t + 60)?[0].volume, 5.);
        let mut bad = file.to_vec();
        let i = bad.len() - 7;
        bad[i] ^= 1;
        assert!(month_slice(&Arc::from(bad), 1., 60, t, t + 60).is_err());
        let dup = csv("1800000000,5,100,103,99,101\n1800000000,5,100,103,99,101\n")?;
        assert!(month_slice(&dup, 1., 60, t, t + 60).is_err());
        assert!(month_slice(&file, 1., 60, t, next_month(t)? + 60).is_err());
        Ok(())
    }

    #[test]
    fn a_finished_month_changes_its_key_once_and_older_ranges_stay_reusable() -> Result<()> {
        use crate::workbench::replay::parse;
        let t = parse("2026-11-28")?;
        let dec = parse("2026-12-01")?;
        let jan = parse("2027-01-01")?;
        assert_eq!(published_boundary(t, dec, dec - 1)?, t);
        assert_eq!(published_boundary(t, dec, dec + 5 * 3600)?, t);
        assert_eq!(published_boundary(t, dec, dec + 6 * 3600)?, dec);
        assert_eq!(published_boundary(t, dec, jan + 86400)?, dec);
        assert_eq!(published_boundary(t, dec + 3600, dec + 86400)?, dec);
        assert_eq!(published_boundary(t, dec + 3600, jan + 86400)?, dec + 3600);
        Ok(())
    }
}
