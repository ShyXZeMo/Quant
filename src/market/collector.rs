//! Explicit public-history collection. Network I/O happens before publication.
//! Closed-bar history uses an end-of-bar visibility assumption, never a live fill clock.
use super::{
    Event,
    archive::{self, Archive},
    validate_next,
};
use crate::{
    domain::{Bar, Instrument, fingerprint},
    exchange::public::Feed,
    storage::Store,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, redirect::Policy};
use sqlx::QueryBuilder;
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod archives;
pub(crate) mod gate_parts;
mod throttle;
pub(crate) use archives::{archive_length, gate_archive};
pub(crate) use throttle::Throttled;

const HOT_ROWS: usize = 8192;

pub struct Request<'a> {
    pub instrument: &'a Instrument,
    pub interval: u32,
    pub end: Option<i64>,
    pub count: u32,
    pub response: Option<&'a [u8]>,
}

pub async fn collect(db: &Store, request: Request<'_>) -> Result<Archive> {
    let Request {
        instrument,
        interval,
        end,
        count,
        response,
    } = request;
    let feed = Feed::new(instrument, interval)?;
    ensure!((1..=50000).contains(&count), "采集条数应在 1 至 50000 之间");
    let step = i64::from(interval);
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    // Allow a short publication delay at a wall-clock boundary.
    let end = end.unwrap_or_else(|| (now - 3) / step * step);
    ensure!(
        end >= step * i64::from(count) && end % step == 0 && end <= now,
        "结束时间须为已收盘的 UTC 整周期秒数"
    );
    let start = end - step * i64::from(count);
    let stream = fingerprint(&(instrument, interval))?;
    let mut rows = if let Some(raw) = response {
        feed.decode(raw, start, end)?
    } else {
        let mut cache = read_cache(db, &stream, start, end).await?;
        let client = client()?;
        let mut cursor = start;
        while cursor < end {
            let stop = (cursor + feed.page_size() * step).min(end);
            if (cursor + step..=stop)
                .step_by(interval as usize)
                .any(|t| !cache.contains_key(&t))
            {
                let body = get(&client, &feed.url(cursor, stop)).await?;
                let page = feed.decode(&body, cursor, stop)?;
                ensure!(
                    !page.is_empty(),
                    "公开行情为空，时间范围 {cursor} 至 {stop}"
                );
                for bar in page {
                    if let Some(prev) = cache.insert(bar.ts, bar) {
                        ensure!(
                            prev == bar,
                            "公开行情发生修订 {}，请用明确的数据快照重新归档",
                            bar.ts
                        );
                    }
                }
                if stop < end {
                    tokio::time::sleep(Duration::from_millis(220)).await;
                }
            }
            cursor = stop;
        }
        cache.into_values().collect()
    };
    let mut last = None;
    for &bar in &rows {
        validate_next(last, bar, interval)?;
        last = Some(bar);
    }
    ensure!(
        rows.len() == count as usize
            && rows[0].ts == start + step
            && rows.last().is_some_and(|b| b.ts == end),
        "请求 {count} 根已收盘 K 线，实际收到 {} 根，拒绝填补缺失价格",
        rows.len()
    );

    let _guard = db.write_guard()?;
    let recent = rows.split_off(rows.len().saturating_sub(HOT_ROWS));
    let tail = recent.clone();
    let root = db.public_archives();
    let inst = instrument.clone();
    let meta = tokio::task::spawn_blocking(move || {
        archive::create(&root, &inst, interval, rows.into_iter().chain(tail).map(Ok))
    })
    .await??;
    write_cache(db, &stream, &meta, &recent).await?;
    Ok(meta)
}

pub(crate) fn client() -> Result<Client> {
    public_client(6, 15)
}

// Historical compressed files have a different latency budget from the ticker.
pub(crate) fn archive_client() -> Result<Client> {
    public_client(12, 45)
}

fn public_client(connect: u64, timeout: u64) -> Result<Client> {
    Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .timeout(Duration::from_secs(timeout))
        .connect_timeout(Duration::from_secs(connect))
        .user_agent(concat!("QuantXZeMo/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(Into::into)
}

// Public spot deals can be much larger than an ordinary K-line page.
// A dedicated streaming reader enforces its own size, timeout and CRC checks.
pub(crate) async fn spot_deals(symbol: &str, month: &str) -> Result<reqwest::Response> {
    const HOST: &str = "download.gatedata.org";
    ensure!(
        !symbol.is_empty()
            && symbol
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            && month.len() == 6
            && month.bytes().all(|b| b.is_ascii_digit()),
        "现货逐笔归档名称无效"
    );
    throttle::check(HOST)?;
    let url = format!("https://{HOST}/spot/deals/{month}/{symbol}-{month}.csv.gz");
    let response = public_client(12, 240)?.get(url).send().await?;
    throttle::observe(HOST, &response)?;
    let response = response.error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "现货逐笔归档响应不完整"
    );
    Ok(response)
}

/// Streaming archive response. Restrict this longer read budget to the
/// fixed public USD-M archive origin. No credentials or redirects.
pub(crate) async fn trade_day(url: &str, offset: u64) -> Result<reqwest::Response> {
    const HOST: &str = "data.binance.vision";
    ensure!(
        url.starts_with("https://data.binance.vision/data/futures/um/daily/trades/"),
        "不支持的公开逐笔成交归档"
    );
    throttle::check(HOST)?;
    let client = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(25))
        .timeout(Duration::from_secs(480))
        .user_agent(concat!("QuantXZeMo/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut request = client.get(url);
    if offset > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
    }
    let response = request.send().await?;
    throttle::observe(HOST, &response)?;
    Ok(response.error_for_status()?)
}

pub(crate) async fn get(client: &Client, url: &str) -> Result<Vec<u8>> {
    let mib = if url == "https://fapi.binance.com/fapi/v1/exchangeInfo" {
        8
    } else {
        2
    };
    get_bounded(client, url, mib).await
}

pub(crate) async fn get_bounded(client: &Client, url: &str, mib: usize) -> Result<Vec<u8>> {
    let endpoint = reqwest::Url::parse(url)?;
    let host = endpoint
        .host_str()
        .context("公开行情地址缺少域名")?
        .to_owned();
    throttle::check(&host)?;
    let mut request = client.get(endpoint);
    if url.starts_with("https://api.gateio.ws/") {
        request = request.header("X-Gate-Size-Decimal", "1");
        if url.starts_with("https://api.gateio.ws/api/v4/futures/usdt/trades?")
            && url.contains("&offset=")
        {
            request = request.header("timeUnit", "microsecond");
        }
    }
    let mut response = request.send().await?;
    throttle::observe_rest(&host, &mut response).await?;
    let mut response = response.error_for_status()?;
    ensure!(response.status().is_success(), "拒绝公开行情重定向");
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await? {
        ensure!(
            bytes.len() + part.len() <= mib.min(8) * 1024 * 1024,
            "公开行情响应超过单页上限"
        );
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

async fn read_cache(db: &Store, id: &str, start: i64, end: i64) -> Result<BTreeMap<i64, Bar>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT payload FROM bars WHERE stream=? AND ts>? AND ts<=? ORDER BY ts",
    )
    .bind(id)
    .bind(start)
    .bind(end)
    .fetch_all(&db.market)
    .await?;
    rows.into_iter()
        .map(|r| {
            let bar: Bar = serde_json::from_str(&r)?;
            Ok((bar.ts, bar))
        })
        .collect()
}

async fn write_cache(db: &Store, id: &str, meta: &Archive, rows: &[Bar]) -> Result<()> {
    let mut tx = db.market.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("INSERT INTO streams(id,instrument,interval_secs,last_ts,version) VALUES(?,?,?,?,?)
      ON CONFLICT(id) DO UPDATE SET last_ts=excluded.last_ts,version=excluded.version WHERE streams.last_ts<=excluded.last_ts")
        .bind(id).bind(serde_json::to_string(&meta.instrument)?).bind(meta.interval_secs).bind(meta.to).bind(&meta.id)
        .execute(&mut *tx).await?;
    for chunk in rows.chunks(200) {
        let values = chunk
            .iter()
            .map(|bar| Ok((bar.ts, serde_json::to_string(bar)?)))
            .collect::<Result<Vec<_>>>()?;
        let mut query = QueryBuilder::new("INSERT INTO bars(stream,ts,payload) ");
        query.push_values(values, |mut row, (ts, payload)| {
            row.push_bind(id).push_bind(ts).push_bind(payload);
        });
        query.push(" ON CONFLICT(stream,ts) DO UPDATE SET payload=excluded.payload");
        query.build().execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM bars WHERE stream=? AND ts < (SELECT ts FROM bars WHERE stream=? ORDER BY ts DESC LIMIT 1 OFFSET ?)")
        .bind(id).bind(id).bind(HOT_ROWS as i64 - 1).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn publish_events(db: &Store, events: &[Event]) -> Result<u64> {
    ensure!(
        !events.is_empty() && events.len() <= 50_000,
        "事件文件应含 1 至 50000 项"
    );
    let _guard = db.write_guard()?;
    let mut tx = db.market.begin().await?;
    let mut inserted = 0;
    for event in events {
        event.validate()?;
        inserted+=sqlx::query("INSERT INTO events(id,occurred_at,visible_at,payload) VALUES(?,?,?,?) ON CONFLICT(id) DO NOTHING")
            .bind(fingerprint(event)?).bind(event.occurred_at).bind(event.visible_at).bind(serde_json::to_string(event)?)
            .execute(&mut *tx).await?.rows_affected();
    }
    tx.commit().await?;
    Ok(inserted)
}

/// The caller copies these events into the immutable job snapshot.
pub async fn events(db: &Store, from: i64, to: i64) -> Result<Vec<Event>> {
    ensure!(from >= 0 && to >= from, "事件区间无效");
    let payloads:Vec<String>=sqlx::query_scalar("SELECT payload FROM events WHERE visible_at BETWEEN ? AND ? ORDER BY visible_at,id LIMIT 10001")
        .bind(from).bind(to).fetch_all(&db.market).await?;
    ensure!(
        payloads.len() <= 10_000,
        "区间内超过 10000 项事件，请缩短时间范围"
    );
    payloads
        .iter()
        .map(|r| serde_json::from_str(r).context("读取事件失败"))
        .collect()
}
