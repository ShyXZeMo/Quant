//! Ten-second backtest gaps can outlive the OKX one-second REST window.
//! Read individual USD-M prints into a temporary file. Grouped trades can
//! span a close and report later volume at the time of the first print.
//! Check each reconstructed minute against the official minute archive,
//! and emit only buckets with actual trades. Research only.
use super::{Bar, DAY, Result, Venue, Window, ensure, quotes};
use crate::{
    market::collector,
    workbench::{
        history::cache::{Cache, daily::checksum},
        tape,
    },
};
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read};
use tokio::{io::AsyncWriteExt, sync::Semaphore};

const COMPRESSED: u64 = 256 * 1024 * 1024;
const EXPANDED: u64 = 2 * 1024 * 1024 * 1024;
static DOWNLOAD: Semaphore = Semaphore::const_new(1);

fn fold(input: impl Read, day: i64) -> Result<Vec<Bar>> {
    let mut reader = BufReader::new(input.take(EXPANDED + 1));
    let mut text = String::with_capacity(128);
    let mut rows: Vec<Bar> = Vec::with_capacity(8640);
    let mut last = None;
    let mut last_ms = day * 1000;
    let mut header = true;
    loop {
        text.clear();
        if reader.by_ref().take(513).read_line(&mut text)? == 0 {
            break;
        }
        ensure!(text.len() <= 512, "逐笔成交记录过长");
        if header && text.trim_end() == "id,price,qty,quote_qty,time,is_buyer_maker" {
            header = false;
            continue;
        }
        header = false;
        let mut cols = text.trim_end().split(',');
        let mut next = || cols.next().context("逐笔成交记录不完整");
        let id = next()?.parse::<u64>()?;
        let price = next()?.parse::<f64>()?;
        let size = next()?.parse::<f64>()?;
        let quote = next()?.parse::<f64>()?;
        let ms = next()?.parse::<i64>()?;
        // Published trade IDs can skip. Do not invent a trade or rely on
        // numerical continuity to prove volume. See verified_minutes.
        ensure!(
            last.is_none_or(|prev| id > prev)
                && ms >= last_ms
                && ms < (day + DAY) * 1000
                && price.is_finite()
                && price > 0.
                && size.is_finite()
                && size > 0.
                && quote.is_finite()
                && quote >= 0.
                && matches!(next()?, "true" | "false" | "True" | "False")
                && cols.next().is_none(),
            "逐笔成交时间、编号、数量或价格无效"
        );
        last = Some(id);
        last_ms = ms;
        let ts = (ms / 10000 + 1) * 10;
        if let Some(row) = rows.last_mut().filter(|b| b.ts == ts) {
            row.high = row.high.max(price);
            row.low = row.low.min(price);
            row.close = price;
            row.volume += size;
        } else {
            rows.push(Bar {
                ts,
                open: price,
                high: price,
                low: price,
                close: price,
                volume: size,
                ..Bar::default()
            });
        }
    }
    ensure!(
        reader.into_inner().limit() > 0 && !rows.is_empty(),
        "逐笔成交内容过大或为空"
    );
    for b in &rows {
        b.validate(10)?;
    }
    Ok(rows)
}

// Verify each minute using the complete day, even if only a few seconds
// were requested. A missing or conflicting minute stays open for another
// provider. Never distribute its price or volume across missing slots.
fn verified_minutes(rows: &[Bar], minutes: &[Bar], day: i64) -> Vec<Bar> {
    let mut verified = Vec::with_capacity(rows.len());
    let index = |b: &Bar| (b.ts - 1 - day) / 60;
    for group in rows.chunk_by(|a, b| index(a) == index(b)) {
        let Some((last, rest)) = group.split_last() else {
            continue;
        };
        let slot = index(last);
        let Some(official) = minutes.get(slot as usize) else {
            continue;
        };
        let observed = tape::combine_tail(rest, *last);
        if official.ts == day + (slot + 1) * 60
            && (observed.open, observed.high, observed.low, observed.close)
                == (official.open, official.high, official.low, official.close)
            && (observed.volume - official.volume).abs() <= 1e-7 + official.volume * 1e-9
        {
            verified.extend_from_slice(group);
        }
    }
    verified
}

// Resume a dropped connection only if the server confirms the exact tail
// of the same size. The digest still covers the whole archive, never a part.
async fn download<F: Future<Output = Result<reqwest::Response>>>(
    digest: [u8; 32],
    mut request: impl FnMut(u64) -> F,
) -> Result<std::fs::File> {
    let mut file = tokio::fs::File::from_std(tempfile::tempfile()?);
    let mut hasher = Sha256::new();
    let mut count = 0;
    let mut total = None;
    for attempt in 0..=2 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400 * attempt)).await;
        }
        let mut response = request(count).await?;
        total = collector::archive_length(&response, count, total, COMPRESSED)?;
        loop {
            match response.chunk().await {
                Ok(Some(part)) => {
                    count += part.len() as u64;
                    ensure!(count <= total.unwrap_or(COMPRESSED), "逐笔成交日档过大");
                    hasher.update(&part);
                    file.write_all(&part).await?;
                }
                Ok(None) => break,
                Err(e)
                    if attempt < 2
                        && total.is_some_and(|n| count < n)
                        && (e.is_timeout() || e.is_body() || e.is_decode()) =>
                {
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if total.is_none_or(|n| count == n) {
            ensure!(
                digest == <[u8; 32]>::from(hasher.finalize()),
                "逐笔成交日档校验失败"
            );
            file.flush().await?;
            return Ok(file.into_std().await);
        }
    }
    anyhow::bail!("逐笔成交日档下载不完整")
}

async fn load(cache: &Cache, symbol: &str, day: i64) -> Result<Vec<Bar>> {
    let contract = Venue::Binance.contract(symbol)?;
    let stamp = super::date(day)?.format("%F");
    let name = format!("{contract}-trades-{stamp}");
    let url =
        format!("https://data.binance.vision/data/futures/um/daily/trades/{contract}/{name}.zip");
    let expected = checksum(
        &name,
        &quotes::fetch(format!("{url}.CHECKSUM"), 3600).await?,
    )?;
    let minutes = cache.binance_day(symbol, day, 60).await?;
    let file = download(expected, |offset| collector::trade_day(&url, offset)).await?;
    tokio::task::spawn_blocking(move || {
        let mut archive = zip::ZipArchive::new(file)?;
        ensure!(archive.len() == 1, "日档文件数错误");
        let csv = archive.by_name(&format!("{name}.csv"))?;
        ensure!(csv.is_file() && csv.size() <= EXPANDED, "逐笔成交文件无效");
        Ok(verified_minutes(&fold(csv, day)?, &minutes, day))
    })
    .await?
}

// When a day has many holes we only need one download. Window::merge
// discards every row already present, preserving native prices and origin.
#[derive(Default)]
pub(super) struct Days(std::collections::BTreeSet<i64>);

impl Days {
    pub(super) fn plan(
        &self,
        gaps: Vec<std::ops::Range<i64>>,
        fast: bool,
        now: i64,
    ) -> Vec<std::ops::Range<i64>> {
        let mut parts = std::collections::BTreeMap::new();
        for gap in gaps {
            let mut cursor = gap.start;
            while cursor < gap.end {
                let day = cursor / DAY * DAY;
                let stop = gap.end.min(day + DAY);
                if day + DAY <= now && !self.0.contains(&day) {
                    let (range, seconds) = parts.entry(day).or_insert((cursor..stop, 0));
                    range.end = stop;
                    *seconds += stop - cursor;
                }
                cursor = stop;
            }
        }
        parts
            .into_iter()
            .filter(|(day, (_, seconds))| !fast || *seconds >= 3600 && *day >= now - 89 * DAY)
            .map(|(_, (range, _))| range)
            .collect()
    }

    pub(super) async fn read(
        &mut self,
        window: Window,
        fast: bool,
        load: impl Future<Output = Result<Vec<Bar>>>,
    ) -> Result<Vec<Bar>> {
        // Allow a short attempt before the one-second source, then a
        // longer attempt only for days neither source could supply.
        let limit = std::time::Duration::from_secs(if fast { 60 } else { 480 });
        match tokio::time::timeout(limit, load).await {
            Err(_) => Ok(vec![]),
            Ok(Err(e)) if quotes::temporary(&e) => Ok(vec![]),
            Ok(data) => {
                self.0.insert(window.start / DAY * DAY);
                super::available(data)
            }
        }
    }
}

pub(super) async fn missing(
    cache: &Cache,
    inst: &crate::domain::Instrument,
    w: Window,
) -> Result<Vec<Bar>> {
    let day = w.start / DAY * DAY;
    ensure!(w.start < w.end && w.end <= day + DAY, "日档区间错误");
    let _slot = DOWNLOAD.acquire().await?;
    let mut rows = cache
        .verified_trade_day(inst, day, load(cache, &inst.symbol, day))
        .await?;
    rows.retain(|b| b.ts > w.start && b.ts <= w.end);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn a_day_is_requested_once_except_when_a_slow_read_left_gaps() -> Result<()> {
        let now = DAY * 100;
        let mut days = Days::default();
        let ranges = || {
            vec![
                DAY..DAY * 2,
                DAY * 97..DAY * 97 + 10,
                DAY * 98..DAY * 98 + 3600,
                DAY * 98 + 4000..DAY * 99 + 5000,
                now..now + 100,
            ]
        };
        assert_eq!(
            days.plan(ranges(), true, now),
            [DAY * 98..DAY * 99, DAY * 99..DAY * 99 + 5000]
        );
        for d in [98, 99] {
            let w = Window {
                start: d * DAY,
                end: (d + 1) * DAY,
                step: 10,
            };
            days.read(w, true, async move {
                if d == 98 {
                    return Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
                }
                Ok(vec![])
            })
            .await?;
        }
        assert_eq!(
            days.plan(ranges(), false, now),
            [DAY..DAY * 2, DAY * 97..DAY * 97 + 10, DAY * 98..DAY * 99]
        );
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_archive_can_resume_only_at_the_verified_byte() -> Result<()> {
        use tokio::{io::AsyncReadExt, net::TcpListener};
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", server.local_addr()?);
        let serve = tokio::spawn(async move {
            for response in [
                "200 OK\r\nContent-Length: 6\r\n\r\nabc",
                "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef",
            ] {
                let (mut socket, _) = server.accept().await.unwrap();
                assert!(socket.read(&mut [0; 2048]).await.unwrap() > 0);
                socket
                    .write_all(format!("HTTP/1.1 {response}").as_bytes())
                    .await
                    .unwrap();
            }
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(4))
            .build()?;
        let mut offsets = vec![];
        let mut file = download(Sha256::digest(b"abcdef").into(), |offset| {
            offsets.push(offset);
            let request = client.get(&url);
            async move { Ok(request.send().await?) }
        })
        .await?;
        serve.await?;
        assert_eq!(offsets, [0, 3]);
        use std::io::Seek;
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"abcdef");
        for (code, range) in [
            (200, "bytes 3-5/6"),
            (206, "bytes 2-5/6"),
            (206, "bytes 3-5/9"),
        ] {
            let response = axum::http::Response::builder()
                .status(code)
                .header("Content-Range", range)
                .body("def")
                .unwrap()
                .into();
            assert!(collector::archive_length(&response, 3, Some(6), COMPRESSED).is_err());
        }
        let mismatch = download([0; 32], |_| {
            std::future::ready(Ok(axum::http::Response::new("abc").into()))
        })
        .await;
        assert!(mismatch.is_err());
        Ok(())
    }

    #[test]
    fn actual_trade_times_split_same_price_prints_at_the_close() -> Result<()> {
        let csv = "id,price,qty,quote_qty,time,is_buyer_maker\n1,10,0.25,2.5,155,true\n2,12,0.5,6,9999,false\n4,12,1,12,10000,true\n5,11,1,11,30001,false\n6,13,2,26,60000,true\n";
        let rows = fold(csv.as_bytes(), 0)?;
        assert_eq!(
            rows.iter().map(|b| b.ts).collect::<Vec<_>>(),
            [10, 20, 40, 70]
        );
        assert_eq!(
            (rows[0].open, rows[0].close, rows[0].volume),
            (10., 12., 0.75)
        );
        assert_eq!((rows[1].open, rows[1].volume), (12., 1.));
        let mut official = [
            Bar {
                ts: 60,
                open: 10.,
                high: 12.,
                low: 10.,
                close: 11.,
                volume: 2.75,
                ..Bar::default()
            },
            Bar { ts: 120, ..rows[3] },
        ];
        assert_eq!(verified_minutes(&rows, &official, 0), rows);
        official[0].volume += 1.;
        assert_eq!(verified_minutes(&rows, &official, 0), rows[3..]);
        official[1].open = 12.;
        assert!(verified_minutes(&rows, &official, 0).is_empty());
        assert!(verified_minutes(&rows, &[], 0).is_empty());
        for broken in [
            csv.replace("9999", "10001"),
            csv.replace("4,12", "2,12"),
            csv.replace("5,11", "3,11"),
            csv.replace("60000", "86400000"),
            csv.replace("0.25", "NaN"),
            csv.replace(",11,30001", ",inf,30001"),
            csv.replace("9999,false", "9999,false,extra"),
            "1,10,0.25,2,4,155,true\n".into(),
        ] {
            assert!(fold(broken.as_bytes(), 0).is_err());
        }
        Ok(())
    }
}
