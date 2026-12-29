//! Separate USD-M contract-quantity archives from candles and notional OI.
use super::{Cache, DAY, daily, fingerprint, quotes};
use crate::market::OpenInterest;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDateTime};

fn parse(csv: &[u8], symbol: &str, day: i64) -> Result<Vec<OpenInterest>> {
    let mut reader = csv::Reader::from_reader(csv);
    let headers = reader.headers()?;
    let column = |name: &str| {
        headers
            .iter()
            .position(|v| v == name)
            .with_context(|| format!("持仓量归档缺少 {name}"))
    };
    let (at, contract, qty) = (
        column("create_time")?,
        column("symbol")?,
        column("sum_open_interest")?,
    );
    let mut rows = Vec::with_capacity(288);
    for record in reader.records() {
        let r = record?;
        let ts = NaiveDateTime::parse_from_str(&r[at], "%Y-%m-%d %H:%M:%S")?
            .and_utc()
            .timestamp();
        ensure!(
            &r[contract] == symbol && (day..day + DAY).contains(&ts) && rows.len() < 576,
            "持仓量日期、条数或合约不正确"
        );
        rows.push(OpenInterest {
            ts,
            value: r[qty].parse()?,
            visible_at: None,
        });
    }
    // The official 2020-09-01 BTC archive repeats the entire series.
    // Accept identical observations only. Conflicting duplicates still fail.
    rows.sort_unstable_by_key(|r| r.ts);
    rows.dedup();
    OpenInterest::validate(&rows)?;
    ensure!(!rows.is_empty(), "持仓量日归档为空");
    Ok(rows)
}

/// Only list the first official archive key when discovering the calendar.
/// No candles or metrics files are downloaded here.
pub(in crate::workbench) async fn first(symbol: &str) -> Result<Option<i64>> {
    let prefix = format!("data/futures/um/daily/metrics/{symbol}/");
    let url = format!(
        "https://s3-ap-northeast-1.amazonaws.com/data.binance.vision?prefix={prefix}&max-keys=1"
    );
    let raw = quotes::historical_page(|| quotes::fetch(url.clone(), 3600)).await?;
    let listing = std::str::from_utf8(&raw)?;
    if !listing.contains("<Contents>") && listing.contains("</ListBucketResult>") {
        return Ok(None);
    }
    let date = listing
        .split_once(&format!("<Key>{prefix}{symbol}-metrics-"))
        .and_then(|(_, part)| part.split_once(".zip</Key>"))
        .context("无法确认币安持仓量归档起点，请手动指定回测起点")?
        .0;
    Ok(Some(
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")?
            .and_time(chrono::NaiveTime::MIN)
            .and_utc()
            .timestamp(),
    ))
}

pub(in crate::workbench) async fn day(
    cache: Option<&Cache>,
    symbol: &str,
    day: i64,
) -> Result<Vec<OpenInterest>> {
    let date = DateTime::from_timestamp(day, 0).context("持仓量归档日期无效")?;
    let name = format!("{symbol}-metrics-{}", date.format("%F"));
    let decode = |data: &[u8]| parse(&daily::verified_csv(&name, data)?, symbol, day);
    let key = fingerprint(&("um-oi-quantity-v1", symbol))?;
    if let Some(cache) = cache {
        let bytes: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM candle_chunks WHERE feed=? AND slot=? AND length(data)<=1048576",
        )
        .bind(&key)
        .bind(day)
        .fetch_optional(&cache.pool)
        .await?;
        if let Some(bytes) = bytes
            && let Ok(rows) = decode(&bytes)
        {
            return Ok(rows);
        }
    }
    let url =
        format!("https://data.binance.vision/data/futures/um/daily/metrics/{symbol}/{name}.zip");
    let proof = quotes::historical_page(|| quotes::fetch(format!("{url}.CHECKSUM"), 3600)).await?;
    let mut data = daily::checksum(&name, &proof)?.to_vec();
    let archive = quotes::historical_page(|| quotes::fetch(url.clone(), 3600)).await?;
    data.extend_from_slice(&archive);
    let rows = decode(&data)?;
    if let Some(cache) = cache {
        sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
            .bind(key)
            .bind(day)
            .bind(data)
            .execute(&cache.pool)
            .await?;
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_quantity_sorts_utc_and_rejects_wrong_symbol_or_timestamp() {
        let src = "create_time,symbol,sum_open_interest,sum_open_interest_value\n1970-01-01 00:10:00,BTCUSDT,2,15000\n1970-01-01 00:05:00,BTCUSDT,3,20000\n";
        let rows = parse(src.as_bytes(), "BTCUSDT", 0).unwrap();
        let twice = format!("{src}{}", src.split_once('\n').unwrap().1);
        assert_eq!(parse(twice.as_bytes(), "BTCUSDT", 0).unwrap(), rows);
        assert_eq!((rows[0].ts, rows[0].value), (300, 3.));
        for bad in ["ETHUSDT", "BTCUSDT"] {
            let s = src.replace("00:10:00", "00:05:00");
            assert!(parse(s.as_bytes(), bad, 0).is_err());
        }
        assert!(parse(src.as_bytes(), "ETHUSDT", 0).is_err());
        assert!(parse(src.as_bytes(), "BTCUSDT", DAY).is_err());
        assert!(parse(src.replace("00:10:00", "00:09:59").as_bytes(), "BTCUSDT", 0).is_err());
    }
}
