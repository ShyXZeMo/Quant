//! Verified USD-M daily klines for chart replay. These are the same market
//! as the futures REST feed, never a substitute for spot or mark prices.
use super::{Bar, Cache, DAY, Instrument, Result, ensure, fingerprint, quotes};
use crate::exchange::venue::Venue;
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

const LIMIT: usize = 1024 * 1024;

pub(in crate::workbench::history) fn checksum(name: &str, bytes: &[u8]) -> Result<[u8; 32]> {
    ensure!(bytes.len() <= 512, "日归档校验文件过长");
    let mut fields = std::str::from_utf8(bytes)?.split_ascii_whitespace();
    let digest = fields.next().context("日归档缺少校验码")?;
    let file = fields.next().context("日归档缺少文件名")?;
    ensure!(
        file.trim_start_matches('*') == format!("{name}.zip") && fields.next().is_none(),
        "日归档文件名错误"
    );
    let mut sum = [0; 32];
    hex::decode_to_slice(digest, &mut sum)?;
    Ok(sum)
}

fn decode(name: &str, data: &[u8], day: i64, step: u32) -> Result<Vec<Bar>> {
    ensure!(data.len() <= LIMIT, "日归档过大");
    let (expected, raw) = data.split_at_checked(32).context("日归档校验码缺失")?;
    ensure!(Sha256::digest(raw)[..] == *expected, "日归档校验失败");
    let mut archive = zip::ZipArchive::new(Cursor::new(raw))?;
    ensure!(archive.len() == 1, "日归档文件数错误");
    let file = archive.by_name(&format!("{name}.csv"))?;
    ensure!(
        file.is_file() && file.size() <= LIMIT as u64,
        "日归档内容无效"
    );
    // Never extract files to disk or trust a declared uncompressed size.
    let mut csv = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut csv)?;
    ensure!(csv.len() <= LIMIT, "日归档展开过大");
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(&csv[..]);
    let mut cursor = day;
    let mut rows = Vec::new();
    for (i, record) in reader.records().enumerate() {
        let r = record?;
        if i == 0 && r.get(0) == Some("open_time") {
            continue;
        }
        ensure!(
            r.len() >= 7 && cursor < day + DAY && r[0].parse::<i64>()? == cursor * 1000,
            "日归档开盘不连续"
        );
        cursor += i64::from(step);
        ensure!(
            r[6].parse::<i64>()? == cursor * 1000 - 1,
            "日归档收盘时间错误"
        );
        let bar = Bar {
            ts: cursor,
            open: r[1].parse()?,
            high: r[2].parse()?,
            low: r[3].parse()?,
            close: r[4].parse()?,
            volume: r[5].parse()?,
            ..Bar::default()
        };
        bar.validate(step)?;
        rows.push(bar);
    }
    ensure!(cursor == day + DAY, "日归档覆盖不完整");
    Ok(rows)
}

impl Cache {
    async fn binance_day(&self, symbol: &str, day: i64, step: u32) -> Result<Vec<Bar>> {
        let date = chrono::DateTime::from_timestamp(day, 0).context("日归档日期无效")?;
        let contract = Venue::Binance.contract(symbol)?;
        let period = format!("{}m", step / 60);
        let name = format!("{contract}-{period}-{}", date.format("%F"));
        let key = fingerprint(&("chart-um-daily-v1", symbol, step))?;
        let local: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM candle_chunks WHERE feed=? AND slot=? AND length(data)<=1048576",
        )
        .bind(&key)
        .bind(day)
        .fetch_optional(&self.0)
        .await?;
        if let Some(bytes) = local
            && let Ok(rows) = decode(&name, &bytes, day, step)
        {
            return Ok(rows);
        }
        let url = format!(
            "https://data.binance.vision/data/futures/um/daily/klines/{contract}/{period}/{name}.zip"
        );
        let proof = quotes::fetch(format!("{url}.CHECKSUM"), 3600).await?;
        let mut data = checksum(&name, &proof)?.to_vec();
        data.extend_from_slice(&quotes::fetch(url, 3600).await?);
        let rows = decode(&name, &data, day, step)?;
        sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
            .bind(&key)
            .bind(day)
            .bind(&data)
            .execute(&self.0)
            .await?;
        Ok(rows)
    }

    pub(in crate::workbench) async fn chart_daily(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
    ) -> Option<Vec<Bar>> {
        let today = chrono::Utc::now().timestamp() / DAY * DAY;
        if inst.exchange != "binance"
            || !matches!(step, 60 | 300)
            || from < 0
            || from >= to
            || to > today
            || to - from > 3 * DAY
            || from % i64::from(step) != 0
            || to % i64::from(step) != 0
        {
            return None;
        }
        // Missing, corrupt or incomplete archive? Let the caller read the
        // original same-contract REST feed, subject to its rate limits.
        let mut rows = vec![];
        let mut day = from / DAY * DAY;
        while day < to {
            let bars = self.binance_day(&inst.symbol, day, step).await.ok()?;
            rows.extend(bars.into_iter().filter(|b| b.ts > from && b.ts <= to));
            day += DAY;
        }
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::{SimpleFileOptions, ZipWriter};

    fn fixture(count: i64, offset: i64) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(vec![]));
        zip.start_file("prices.csv", SimpleFileOptions::default())?;
        writeln!(zip, "open_time,open,high,low,close,volume,close_time")?;
        for i in 0..count {
            let start = i * 300000;
            writeln!(zip, "{start},2,5,1,4,6,{}", start + 299999 + offset)?;
        }
        let raw = zip.finish()?.into_inner();
        let sum = format!("{}  prices.zip\n", hex::encode(Sha256::digest(&raw)));
        let mut data = checksum("prices", sum.as_bytes())?.to_vec();
        data.extend_from_slice(&raw);
        Ok(data)
    }

    #[test]
    fn only_a_verified_full_utc_day_with_exact_closes_is_reused() -> Result<()> {
        let mut data = fixture(288, 0)?;
        let rows = decode("prices", &data, 0, 300)?;
        assert_eq!(rows.len(), 288);
        assert_eq!((rows[0].ts, rows[287].ts, rows[287].volume), (300, DAY, 6.));
        assert!(decode("prices", &data, DAY, 300).is_err());
        assert!(decode("other", &data, 0, 300).is_err());
        assert!(decode("prices", &fixture(287, 0)?, 0, 300).is_err());
        assert!(decode("prices", &fixture(288, 1)?, 0, 300).is_err());
        data[0] ^= 1;
        assert!(decode("prices", &data, 0, 300).is_err());
        assert!(
            checksum(
                "wrong",
                format!("{}  prices.zip", "00".repeat(32)).as_bytes()
            )
            .is_err()
        );
        Ok(())
    }
}
