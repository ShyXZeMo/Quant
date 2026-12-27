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
use flate2::read::GzDecoder;
use std::io::{BufRead, BufReader, Read};
use std::time::{SystemTime, UNIX_EPOCH};

fn decode(body: &[u8], unit: f64, step: u32, from: i64, to: i64) -> Result<Vec<Bar>> {
    let limit = 48 * 1024 * 1024;
    let mut stream = BufReader::new(GzDecoder::new(body).take(limit + 1));
    let mut bars = vec![];
    let mut row = String::with_capacity(96);
    loop {
        row.clear();
        if stream.read_line(&mut row)? == 0 {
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

pub(super) fn next_month(t: i64) -> Result<i64> {
    Ok(date(t / 86400 * 86400)?
        .with_day(1)
        .context("缺少月初日期")?
        .checked_add_months(Months::new(1))
        .context("日期超出范围")?
        .timestamp())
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
    tokio::task::spawn_blocking(move || decode(&bytes, unit, step, from, to)).await?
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
        let prefer_month = next <= today && to - cursor > 86400 * 4;
        let rows = if prefer_month {
            match archive(inst, base, cursor, next.min(to), true).await {
                Ok(rows) => {
                    until = next.min(to);
                    rows
                }
                Err(_) => archive(inst, base, cursor, until, false).await?,
            }
        } else {
            match archive(inst, base, cursor, until, false).await {
                Ok(rows) => rows,
                Err(_) if cursor >= rest_since => quotes::recent(inst, base, cursor, until).await?,
                Err(_) if next <= today => archive(inst, base, cursor, until, true).await?,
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
}
