//! Large Gate futures trade archives are a single gzip stream. Download it
//! in bounded ranges, keeping a resumable prefix on disk. No prefix is
//! market data until its consumer has checked the entire stream and CRC.
use super::{Client, Duration, Result, archive_client, ensure, throttle};
use anyhow::Context;
use reqwest::{Response, StatusCode, header};
use std::{
    io::{Error, ErrorKind, SeekFrom},
    path::Path,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

const HOST: &str = "download.gatedata.org";
const PART: u64 = 2 * 1024 * 1024;
const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const HEADER: usize = 192;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    tag: String,
    total: u64,
}

impl Version {
    fn valid(&self) -> bool {
        let bytes = self.tag.as_bytes();
        (1..=LIMIT).contains(&self.total)
            && (3..=160).contains(&bytes.len())
            && bytes.first() == Some(&b'"')
            && bytes.last() == Some(&b'"')
            && bytes[1..bytes.len() - 1]
                .iter()
                .all(|b| b.is_ascii_graphic() && *b != b'"')
    }
    fn from_response(response: &Response, start: u64, end: u64) -> Result<Self> {
        let tag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .context("Gate 成交月档缺少版本")?
            .to_owned();
        let range = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .context("Gate 成交月档缺少分片范围")?;
        let total: u64 = range.split_once('/').context("分片总长度缺失")?.1.parse()?;
        let version = Self { tag, total };
        ensure!(
            version.valid() && start < total,
            "Gate 成交月档版本或大小无效"
        );
        let last = end.min(total - 1);
        ensure!(
            response.status() == StatusCode::PARTIAL_CONTENT
                && range == format!("bytes {start}-{last}/{total}")
                && response
                    .content_length()
                    .is_none_or(|n| n == last - start + 1)
                && response
                    .headers()
                    .get(header::CONTENT_ENCODING)
                    .is_none_or(|v| v == "identity"),
            "Gate 成交月档分片范围或长度不匹配"
        );
        Ok(version)
    }
    // The header and bytes are locked together, so a cancelled process
    // cannot leave a sidecar referencing a different generation.
    async fn read(file: &mut File) -> Result<Option<(Self, u64)>> {
        let size = file.metadata().await?.len();
        if size < HEADER as u64 {
            return Ok(None);
        }
        let mut header = [0; HEADER];
        file.rewind().await?;
        file.read_exact(&mut header).await?;
        let total = u64::from_le_bytes(header[..8].try_into()?);
        let offset = size - HEADER as u64;
        let tag = String::from_utf8_lossy(&header[8..])
            .trim_end_matches('\0')
            .to_owned();
        let version = Self { tag, total };
        Ok((version.valid() && offset <= total).then_some((version, offset)))
    }
    async fn write(&self, file: &mut File) -> Result<()> {
        let mut header = [0; HEADER];
        header[..8].copy_from_slice(&self.total.to_le_bytes());
        header[8..8 + self.tag.len()].copy_from_slice(self.tag.as_bytes());
        file.set_len(0).await?;
        file.rewind().await?;
        file.write_all(&header).await?;
        file.flush().await?;
        Ok(())
    }
}

async fn download(
    client: &Client,
    url: &str,
    file: &mut File,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let (mut version, mut offset) = match Version::read(file).await? {
        Some((v, n)) => (Some(v), n),
        None => (None, 0),
    };
    let mut restarted = false;
    let mut stalled = 0;
    let mut requests = 0;
    loop {
        if let Some(v) = &version {
            progress(offset, v.total);
            if offset == v.total {
                file.seek(SeekFrom::Start(HEADER as u64)).await?;
                return Ok(());
            }
        }
        requests += 1;
        if stalled >= 4 || requests > 8192 {
            return Err(Error::new(
                ErrorKind::ConnectionReset,
                "Gate 成交月档分片中断，已保留下载进度",
            )
            .into());
        }
        if stalled > 0 {
            tokio::time::sleep(Duration::from_millis(300 * stalled)).await;
        }
        let stop = (offset + PART - 1).min(version.as_ref().map_or(LIMIT, |v| v.total) - 1);
        let mut req = client
            .get(url)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, format!("bytes={offset}-{stop}"));
        if let Some(v) = &version {
            req = req.header(header::IF_RANGE, &v.tag);
        }
        throttle::check(HOST)?;
        let mut response = match req.send().await {
            Err(e) if e.is_timeout() || e.is_connect() || e.is_request() => {
                stalled += 1;
                continue;
            }
            result => result?,
        };
        throttle::observe(HOST, &response)?;
        if matches!(response.status().as_u16(), 408 | 500 | 502 | 503 | 504) && stalled < 3 {
            stalled += 1;
            continue;
        }
        if version.is_some() && !restarted && matches!(response.status().as_u16(), 200 | 416) {
            // If-Range no longer matched. Never append a full body.
            file.set_len(0).await?;
            version = None;
            offset = 0;
            restarted = true;
            continue;
        }
        response.error_for_status_ref()?;
        let current = Version::from_response(&response, offset, stop)?;
        if let Some(v) = &version {
            if *v != current {
                file.set_len(0).await?;
                anyhow::bail!("Gate 成交月档在分片下载期间变更，已丢弃旧分片")
            }
        } else {
            current.write(file).await?;
            version = Some(current.clone());
        }
        let end = current.total.min(stop + 1);
        let mut part = Vec::with_capacity((end - offset) as usize);
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) => {
                    ensure!(
                        offset + (part.len() + bytes.len()) as u64 <= end,
                        "Gate 成交月档分片越界"
                    );
                    part.extend_from_slice(&bytes);
                }
                Ok(None) => break,
                Err(e) if e.is_timeout() || e.is_body() || e.is_decode() => break,
                Err(e) => return Err(e.into()),
            }
        }
        if part.is_empty() {
            stalled += 1;
            continue;
        }
        file.seek(SeekFrom::Start(HEADER as u64 + offset)).await?;
        file.write_all(&part).await?;
        file.flush().await?;
        offset += part.len() as u64;
        stalled = 0;
    }
}

pub(crate) async fn trades(
    path: &Path,
    symbol: &str,
    month: &str,
    progress: impl FnMut(u64, u64),
) -> Result<std::fs::File> {
    crate::exchange::venue::Venue::Gate.contract(symbol)?;
    ensure!(
        month.len() == 6 && month.bytes().all(|c| c.is_ascii_digit()),
        "Gate 成交月档月份无效"
    );
    let url = format!("https://{HOST}/futures_usdt/trades/{month}/{symbol}-{month}.csv.gz");
    let opened = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    fs2::FileExt::try_lock_exclusive(&opened).context("另一个任务正在准备该 Gate 成交月档")?;
    let mut file = File::from_std(opened);
    download(&archive_client()?, &url, &mut file, progress).await?;
    Ok(file.into_std().await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn transfer(responses: Vec<&'static str>, file: &mut File) -> Result<Vec<String>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let serve = tokio::spawn(async move {
            let mut requests = vec![];
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 2048];
                let mut n = 0;
                while !buf[..n].ends_with(b"\r\n\r\n") {
                    let size = socket.read(&mut buf[n..]).await.unwrap();
                    assert!(size > 0, "incomplete range request");
                    n += size;
                }
                requests.push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                // This server serves exactly one response per accepted
                // socket, including the 200 in the If-Range restart path.
                // Make the client open a new connection even when the next
                // request starts before it observes the previous FIN.
                let (status, body) = response.split_once("\r\n").unwrap();
                let reply = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{body}");
                socket.write_all(reply.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
            requests
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()?;
        let result = download(&client, &url, file, |_, _| {}).await;
        let requests = tokio::time::timeout(Duration::from_secs(4), serve).await??;
        result.map(|_| requests)
    }

    const BEGIN: &str = "206 Partial Content\r\nContent-Length: 6\r\nContent-Range: bytes 0-5/6\r\nETag: \"first\"\r\n\r\nabc";
    const REST: &str = "206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"first\"\r\n\r\ndef";

    #[tokio::test]
    async fn interrupted_transfer_resumes_exact_prefix_across_opens() -> Result<()> {
        let path = tempfile::NamedTempFile::new()?;
        let mut file = File::from_std(path.reopen()?);
        assert!(
            transfer(
                vec![BEGIN, "403 Forbidden\r\nContent-Length: 0\r\n\r\n"],
                &mut file
            )
            .await
            .is_err()
        );
        drop(file);
        let mut file = File::from_std(path.reopen()?);
        let seen = transfer(vec![REST], &mut file).await?;
        assert!(seen[0].contains("range: bytes=3-5") && seen[0].contains("if-range: \"first\""));
        let mut data = vec![];
        file.read_to_end(&mut data).await?;
        assert_eq!(data, b"abcdef");
        // Already complete: do not even open a network connection.
        assert!(transfer(vec![], &mut file).await?.is_empty());
        Ok(())
    }
    #[tokio::test]
    async fn archive_must_not_mix_different_versions_or_offsets() -> Result<()> {
        for tail in [
            "206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"second\"\r\n\r\ndef",
            "206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 2-4/6\r\nETag: \"first\"\r\n\r\ndef",
            "206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: W/\"first\"\r\n\r\ndef",
        ] {
            let mut file = File::from_std(tempfile::tempfile()?);
            assert!(transfer(vec![BEGIN, tail], &mut file).await.is_err());
        }
        let mut file = File::from_std(tempfile::tempfile()?);
        let seen=transfer(vec![BEGIN,"200 OK\r\nContent-Length: 6\r\n\r\nghijkl","206 Partial Content\r\nContent-Length: 6\r\nContent-Range: bytes 0-5/6\r\nETag: \"second\"\r\n\r\nghijkl"],&mut file).await?;
        assert!(!seen[2].contains("if-range:") && seen[2].contains("range: bytes=0-"));
        let mut data = vec![];
        file.read_to_end(&mut data).await?;
        assert_eq!(data, b"ghijkl");
        Ok(())
    }
}
