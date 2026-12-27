//! Gate candle archives are gzip files. A short HTTP body must never end
//! up in the shared cache. Resume only the same representation, then let
//! the candle decoder read the entire file (including its CRC).
use super::{Client, Duration, Result, ensure, throttle};
use anyhow::Context;
use reqwest::{Response, StatusCode, header};
use std::io::{Error, ErrorKind};

const LIMIT: u64 = 8 * 1024 * 1024;

pub(crate) fn archive_length(
    response: &Response,
    offset: u64,
    total: Option<u64>,
    limit: u64,
) -> Result<Option<u64>> {
    if offset == 0 {
        let n = response.content_length();
        ensure!(
            response.status() == StatusCode::OK && n.is_none_or(|v| v > 0 && v <= limit),
            "公开归档过大或不完整"
        );
        return Ok(n);
    }
    let n = total
        .filter(|n| offset < *n && *n <= limit)
        .context("公开归档长度无效")?;
    let expected = format!("bytes {offset}-{}/{n}", n - 1);
    ensure!(
        response.status() == StatusCode::PARTIAL_CONTENT
            && response
                .headers()
                .get(header::CONTENT_RANGE)
                .is_some_and(|value| value == expected.as_str())
            && response.content_length().is_none_or(|v| v == n - offset),
        "公开归档续传区间不匹配"
    );
    Ok(Some(n))
}

pub(crate) async fn gate_archive(client: &Client, url: &str) -> Result<Vec<u8>> {
    const HOST: &str = "download.gatedata.org";
    ensure!(
        url.starts_with("https://download.gatedata.org/"),
        "不支持的公开归档地址"
    );
    let read = read_archive(client, url, HOST);
    tokio::time::timeout(Duration::from_secs(120), read)
        .await
        .map_err(|_| Error::new(ErrorKind::TimedOut, "Gate 公开归档续传超时"))?
}

async fn read_archive(client: &Client, url: &str, host: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut total = None;
    let mut tag = None;
    for attempt in 0..16 {
        let offset = bytes.len() as u64;
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        throttle::check(host)?;
        let mut request = client.get(url).header(header::ACCEPT_ENCODING, "identity");
        if let Some(etag) = &tag {
            request = request
                .header(header::RANGE, format!("bytes={offset}-"))
                .header(header::IF_RANGE, etag);
        }
        let mut response = request.send().await?;
        throttle::observe(host, &response)?;
        response.error_for_status_ref()?;
        total = archive_length(&response, offset, total, LIMIT)?;
        let current = response.headers().get(header::ETAG).filter(|v| {
            let bytes = v.as_bytes();
            bytes.len() > 2
                && bytes.starts_with(b"\"")
                && bytes.ends_with(b"\"")
                && !bytes[1..bytes.len() - 1].contains(&b'"')
        });
        if offset == 0 {
            tag = current.cloned();
        } else {
            ensure!(current == tag.as_ref(), "Gate 公开归档在续传时发生变更");
        }
        loop {
            match response.chunk().await {
                Ok(Some(part)) => {
                    ensure!(
                        (bytes.len() + part.len()) as u64 <= total.unwrap_or(LIMIT),
                        "Gate 归档超出长度限制"
                    );
                    bytes.extend_from_slice(&part);
                }
                Ok(None) if total.is_none_or(|n| bytes.len() as u64 == n) => {
                    ensure!(!bytes.is_empty(), "Gate 公开归档为空");
                    return Ok(bytes);
                }
                Ok(None) => break,
                Err(e) if e.is_body() || e.is_timeout() || e.is_decode() => break,
                Err(e) => return Err(e.into()),
            }
        }
        if tag.is_none()
            || bytes.len() as u64 == offset
            || !total.is_some_and(|n| (bytes.len() as u64) < n)
        {
            break;
        }
    }
    Err(Error::new(ErrorKind::ConnectionReset, "Gate 公开归档下载中断").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn partial(etag: &'static str, tail: Option<&'static str>) -> Result<Vec<u8>> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", server.local_addr()?);
        let serve = tokio::spawn(async move {
            let responses = [
                Some(format!(
                    "200 OK\r\nContent-Length: 6\r\nETag: {etag}\r\n\r\nabc"
                )),
                tail.map(String::from),
            ];
            for (i, response) in responses.into_iter().flatten().enumerate() {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buffer = [0; 2048];
                let n = socket.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
                assert!(request.contains("accept-encoding: identity"));
                assert_eq!(request.contains("range: bytes=3-"), i == 1);
                assert_eq!(request.contains("if-range: \"v1\""), i == 1);
                socket
                    .write_all(format!("HTTP/1.1 {response}").as_bytes())
                    .await
                    .unwrap();
            }
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()?;
        let result = read_archive(&client, &url, "localhost").await;
        tokio::time::timeout(Duration::from_secs(4), serve).await??;
        result
    }

    #[tokio::test]
    async fn resume_only_with_same_strong_tag_and_matching_range() -> Result<()> {
        let tail = "206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef";
        assert_eq!(partial("\"v1\"", Some(tail)).await?, b"abcdef");
        assert!(partial("W/\"v1\"", None).await.is_err());
        assert!(partial("\"v1\"", Some("206 Partial Content\r\nETag: \"v2\"\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef")).await.is_err());
        assert!(
            partial(
                "\"v1\"",
                Some("200 OK\r\nETag: \"v2\"\r\nContent-Length: 6\r\n\r\n123456")
            )
            .await
            .is_err()
        );
        Ok(())
    }
}
