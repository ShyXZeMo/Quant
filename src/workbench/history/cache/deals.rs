//! Gate sometimes omits a complete day of spot klines. For chart replay
//! only, fold the same pair's public trades, retaining no raw trade file.
//! A continuous trade ID sequence alone does not establish a full candle:
//! also verify the time grid and closed, coarser official spot candles.
use super::{Bar, Block, Cache, DAY, Instrument, Result, check_range, ensure, fingerprint, quotes};
use crate::{
    exchange::public::Feed,
    market::collector,
    workbench::{history, tape},
};
use anyhow::Context;
use chrono::Datelike;
use flate2::read::MultiGzDecoder;
use std::io::{BufRead, BufReader, Read};
use tokio::{io::AsyncWriteExt, sync::Semaphore};
use tokio_util::io::SyncIoBridge;

const DOWNLOAD: u64 = 192 * 1024 * 1024;
const EXPANDED: u64 = 896 * 1024 * 1024;
static TRANSFERS: Semaphore = Semaphore::const_new(1);

fn decode(input: impl Read, start: i64, end: i64) -> Result<Vec<Bar>> {
    let mut source = BufReader::new(MultiGzDecoder::new(input).take(EXPANDED + 1));
    let mut line = String::with_capacity(96);
    let mut rows: Vec<Bar> = Vec::new();
    let mut previous = start as f64;
    let mut last: Option<u64> = None;
    loop {
        line.clear();
        if source.by_ref().take(513).read_line(&mut line)? == 0 {
            break;
        }
        ensure!(line.len() <= 512, "现货成交记录过长");
        let mut fields = line.trim_end().split(',');
        let mut field = || fields.next().context("现货成交字段不完整");
        let time = field()?.parse::<f64>()?;
        let id = field()?.parse::<u64>()?;
        let price = field()?.parse::<f64>()?;
        let amount = field()?.parse::<f64>()?;
        ensure!(
            time >= previous
                && time < end as f64
                && last.is_none_or(|before| before.checked_add(1) == Some(id))
                && price.is_finite()
                && price > 0.
                && amount.is_finite()
                && amount > 0.
                && matches!(field()?, "1" | "2")
                && fields.next().is_none(),
            "现货逐笔顺序、编号或价格异常"
        );
        previous = time;
        last = Some(id);
        let ts = (time as i64 / 300 + 1) * 300;
        if let Some(b) = rows.last_mut().filter(|b| b.ts == ts) {
            b.high = b.high.max(price);
            b.low = b.low.min(price);
            b.close = price;
            b.volume += amount;
        } else {
            rows.push(Bar {
                ts,
                open: price,
                high: price,
                low: price,
                close: price,
                volume: amount,
                ..Default::default()
            });
        }
    }
    ensure!(source.into_inner().limit() > 0, "现货逐笔归档展开过大");
    for b in &rows {
        b.validate(300)?;
    }
    ensure!(!rows.is_empty(), "现货逐笔归档为空");
    Ok(rows)
}

async fn download(inst: &Instrument, start: i64, end: i64) -> Result<(Vec<Bar>, Vec<u8>)> {
    let stamp = history::date(start)?.format("%Y%m").to_string();
    let mut response = collector::spot_deals(&inst.symbol, &stamp).await?;
    let length = response.content_length();
    ensure!(length.is_none_or(|n| n <= DOWNLOAD), "现货逐笔归档过大");
    let (mut writer, reader) = tokio::io::duplex(128 * 1024);
    let stream = SyncIoBridge::new(reader);
    let task = tokio::task::spawn_blocking(move || -> Result<_> {
        let block = Block {
            rows: decode(stream, start, end)?,
            origins: vec![],
        };
        let packed = block.pack()?;
        Ok((block.rows, packed))
    });
    let mut total = 0;
    while let Some(bytes) = response.chunk().await? {
        total += bytes.len() as u64;
        ensure!(total <= DOWNLOAD, "现货逐笔归档过大");
        if writer.write_all(&bytes).await.is_err() {
            // Report malformed CSV/gzip, never publish an interrupted read.
            task.await??;
            anyhow::bail!("现货逐笔读取中断");
        }
    }
    drop(writer);
    ensure!(
        total > 0 && length.is_none_or(|n| n == total),
        "现货逐笔下载不完整"
    );
    task.await?
}

fn verify(rows: &[Bar], official: &[Bar], step: u32, from: i64, to: i64) -> Result<()> {
    check_range(official, step, from, to)?;
    let merged = tape::aggregate(rows.to_vec(), 300, step, from, to);
    check_range(&merged, step, from, to)?;
    for (a, b) in merged.iter().zip(official) {
        ensure!(
            (a.open, a.high, a.low, a.close) == (b.open, b.high, b.low, b.close)
                && (a.volume - b.volume).abs() <= 1e-7 + b.volume * 1e-9,
            "现货逐笔与官方行情不一致，收盘于 {}",
            b.ts
        );
    }
    Ok(())
}

impl Cache {
    async fn spot_month(&self, inst: &Instrument, start: i64, end: i64) -> Result<Vec<Bar>> {
        let key = fingerprint(&("chart-gate-spot-deals-v1", &inst.symbol))?;
        let _permit = TRANSFERS.acquire().await?;
        let saved: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM candle_chunks WHERE feed=? AND slot=? AND length(data)<=4194304",
        )
        .bind(&key)
        .bind(start)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(bytes) = saved {
            let instrument = inst.clone();
            if let Ok(block) = tokio::task::spawn_blocking(move || {
                Block::unpack(&bytes, start, end - start, &instrument, 300)
            })
            .await?
                && block.origins.is_empty()
                && block
                    .rows
                    .iter()
                    .all(|b| b.visible() == b.ts && b.volume > 0.)
            {
                return Ok(block.rows);
            }
        }
        let (rows, packed) = download(inst, start, end).await?;
        sqlx::query("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) VALUES(?,?,?)")
            .bind(&key)
            .bind(start)
            .bind(packed)
            .execute(&self.pool)
            .await?;
        Ok(rows)
    }

    pub(in crate::workbench) async fn chart_deals(
        &self,
        inst: &Instrument,
        from: i64,
        to: i64,
    ) -> Result<Vec<Bar>> {
        ensure!(
            inst.exchange == "gate"
                && from >= 1_514_764_800
                && from < to
                && from % 300 == 0
                && to % 300 == 0
                && from / DAY == (to - 1) / DAY,
            "图表现货补读日期无效"
        );
        let start = history::date(from / DAY * DAY)?
            .with_day(1)
            .context("缺少月初日期")?
            .timestamp();
        let end = history::next_month(start)?;
        let now = chrono::Utc::now().timestamp();
        ensure!(end <= now, "本月现货逐笔归档尚未封存");
        let step = if from >= now - 9900 * 900 { 900 } else { 3600 };
        let feed = Feed::new(inst, step)?;
        let width = i64::from(step);
        let left = from / width * width;
        let right = to / width * width;
        let mut rows = self.spot_month(inst, start, end).await?;
        rows.retain(|b| b.ts > left && b.ts <= to);
        check_range(&rows, 300, left, to)?;
        // Compare completed groups only. No post-cutoff price is used to
        // accept a bar, to train an earlier model, or to supply an open.
        if left < right {
            let raw = quotes::window(feed.spot_url(left, right), right).await?;
            let official = feed.spot_bars(&raw, left, right)?;
            verify(&rows, &official, step, left, right)?;
        }
        rows.retain(|b| b.ts > from);
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    fn gz(s: &str) -> Vec<u8> {
        let mut f = GzEncoder::new(Vec::new(), Compression::fast());
        f.write_all(s.as_bytes()).unwrap();
        f.finish().unwrap()
    }
    const TRADES: &str = "0.000001,11,4,1,1\n299.999999,12,3,2,2\n300,13,7,4,1\n899,14,5,6,2\n";
    #[test]
    fn fold_only_trades_inside_their_actual_window() -> Result<()> {
        let rows = decode(gz(TRADES).as_slice(), 0, 900)?;
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (rows[0].ts, rows[0].open, rows[0].close, rows[0].volume),
            (300, 4., 3., 3.)
        );
        assert_eq!((rows[1].ts, rows[1].open), (600, 7.));
        let mut official = Bar {
            ts: 900,
            open: 4.,
            high: 7.,
            low: 3.,
            close: 5.,
            volume: 13.,
            ..Default::default()
        };
        verify(&rows, &[official], 900, 0, 900)?;
        official.volume += 0.01;
        assert!(verify(&rows, &[official], 900, 0, 900).is_err());
        official.volume = 13.;
        official.close = 5.01;
        assert!(verify(&rows, &[official], 900, 0, 900).is_err());
        assert!(verify(&rows[..2], &[official], 900, 0, 900).is_err());
        Ok(())
    }
    #[test]
    fn reject_discontinuous_ids_invalid_fields_and_damaged_gzip() {
        for bad in [
            TRADES.replace(",12,", ",11,"),
            TRADES.replace(",14,", ",15,"),
            TRADES.replace("899,", "299,"),
            TRADES.replace("899,", "900,"),
            TRADES.replace("899,", "NaN,"),
            TRADES.replace(",7,", ",inf,"),
            TRADES.replace(",6,", ",-1,"),
            TRADES.replace(",6,2", ",6,3"),
            "1".repeat(1024),
            String::new(),
        ] {
            assert!(decode(gz(&bad).as_slice(), 0, 900).is_err());
        }
        let mut bytes = gz(TRADES);
        bytes.pop();
        assert!(decode(&bytes[..], 0, 900).is_err());
        let mut bytes = gz(TRADES);
        let crc = bytes.len() - 8;
        bytes[crc] ^= 1;
        assert!(decode(&bytes[..], 0, 900).is_err());
    }
}
