//! Unauthenticated, read-only market data. Strategy inputs never supply a
//! host or credentials. Administrator endpoints use feeds::public separately.
use crate::{
    domain::{Bar, Instrument},
    exchange::public::Feed,
    market::collector,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};

pub(super) const GATE: &str = "https://api.gateio.ws/api/v4/futures/usdt";
static CHANNELS: Semaphore = Semaphore::const_new(4);
static CLIENT: LazyLock<Result<reqwest::Client>> = LazyLock::new(collector::client);
// A day-by-day replay may request a missing monthly file dozens of times.
// Only explicit archive misses are shared, for at most one minute.
#[derive(Clone, Copy, Debug)]
struct MissingArchive(reqwest::StatusCode);
impl std::fmt::Display for MissingArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gate 公开归档暂不可用（{}）", self.0)
    }
}

struct Cached {
    url: String,
    body: Result<Arc<[u8]>, MissingArchive>,
    expires: Instant,
}
impl Cached {
    fn size(&self) -> usize {
        self.body.as_ref().map_or(0, |body| body.len())
    }
}
static CACHE: Mutex<VecDeque<Cached>> = Mutex::const_new(VecDeque::new());

// The same chart, strategy and overview often request the same URL in parallel.
// Only the first reader occupies a download slot, the rest recheck the cache.
type Flights = HashMap<String, Weak<Mutex<()>>>;
fn flight(url: &str) -> Arc<Mutex<()>> {
    static READS: LazyLock<std::sync::Mutex<Flights>> = LazyLock::new(Default::default);
    let mut map = READS.lock().unwrap();
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = map.get(url).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(url.into(), Arc::downgrade(&lock));
    lock
}

// Keep small live fallbacks independent of long-running archive downloads.
// They are shared by the stream broker and never populate the response cache.
pub(super) async fn live_tail(url: String) -> Result<Vec<u8>> {
    static LIVE: Semaphore = Semaphore::const_new(4);
    let _slot = LIVE.acquire().await?;
    let client = CLIENT
        .as_ref()
        .map_err(|e| anyhow::anyhow!("无法初始化行情客户端 {e}"))?;
    collector::get(client, &url).await
}

// Only idempotent public reads may be retried. A peer may close a pooled
// connection mid-response without surfacing an underlying io::Error.
// Never turn a ban, permission failure or malformed price data into a data gap.
pub(super) fn temporary(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind;
    if let Some(e) = error.downcast_ref::<reqwest::Error>() {
        if let Some(status) = e.status() {
            return matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504);
        }
        if e.is_timeout() || e.is_connect() || e.is_request() || e.is_body() {
            return true;
        }
    }
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                ErrorKind::TimedOut
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::ConnectionRefused
                    | ErrorKind::NotConnected
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
            )
        })
    })
}

async fn archive_request<F: Future<Output = Result<Vec<u8>>>>(
    mut read: impl FnMut() -> F,
) -> Result<Vec<u8>> {
    match read().await {
        Err(error) if temporary(&error) => {
            tokio::time::sleep(Duration::from_millis(400)).await;
            read().await
        }
        result => result,
    }
}

pub(super) async fn fetch(url: String, ttl: u64) -> Result<Arc<[u8]>> {
    fetch_on(url, ttl, &CHANNELS, false).await
}

// Rate lookups, including a late mark for a past cutoff, never consume
// the channels used to finish a live candle. Coalesce within each lane.
pub(super) async fn funding(url: String, ttl: u64) -> Result<Arc<[u8]>> {
    static RATES: Semaphore = Semaphore::const_new(2);
    fetch_on(url, ttl, &RATES, true).await
}
async fn fetch_on(
    url: String,
    ttl: u64,
    channels: &Semaphore,
    financing: bool,
) -> Result<Arc<[u8]>> {
    let read = if financing {
        flight(&format!("funding|{url}"))
    } else {
        flight(&url)
    };
    let _guard = read.lock().await;
    if let Some(found) = CACHE
        .lock()
        .await
        .iter()
        .find(|row| row.url == url && row.expires > Instant::now())
    {
        return found.body.clone().map_err(anyhow::Error::msg);
    }
    // Many historical pages for spot, reference and marks share one venue
    // budget. Space cache misses without delaying uncached close-boundary
    // observations or taking a connection slot while waiting.
    let oi_history = url
        .starts_with("https://openapi.okx.com/api/v5/rubik/stat/contracts/open-interest-history?");
    if ttl != 0 && (url.starts_with("https://openapi.okx.com/api/v5/market/history-") || oi_history)
    {
        static NEXT: Mutex<Option<Instant>> = Mutex::const_new(None);
        let mut next = NEXT.lock().await;
        if let Some(at) = *next {
            tokio::time::sleep_until(at.into()).await;
        }
        *next = Some(Instant::now() + Duration::from_millis(if oi_history { 210 } else { 170 }));
    }
    let _slot = channels.acquire().await?;
    static ARCHIVES: LazyLock<Result<reqwest::Client>> = LazyLock::new(collector::archive_client);
    let file = url.starts_with("https://download.gatedata.org/");
    let client = if file { &ARCHIVES } else { &CLIENT }
        .as_ref()
        .map_err(|e| anyhow::anyhow!("无法初始化行情客户端 {e}"))?;
    let bytes = if file {
        archive_request(|| Box::pin(collector::gate_archive(client, &url))).await
    } else {
        collector::get(client, &url).await
    }
    .context("读取交易所公开行情失败");
    let body: Result<Arc<[u8]>, MissingArchive> = match bytes {
        Ok(bytes) => Ok(Arc::from(bytes)),
        Err(e) if file => match missing_status(&e) {
            Some(status) => Err(MissingArchive(status)),
            None => return Err(e),
        },
        Err(e) => return Err(e),
    };
    let ttl = if body.is_err() { ttl.min(60) } else { ttl };
    let size_of_new = body.as_ref().map_or(0, |b| b.len());
    let mut cache = CACHE.lock().await;
    let now = Instant::now();
    cache.retain(|row| row.expires > now && row.url != url);
    let mut size: usize = cache.iter().map(Cached::size).sum();
    while cache.len() >= 96 || size + size_of_new > 16 * 1024 * 1024 {
        let Some(row) = cache.pop_front() else { break };
        size -= row.size();
    }
    cache.push_back(Cached {
        url,
        body: body.clone(),
        expires: now + Duration::from_secs(ttl),
    });
    body.map_err(anyhow::Error::msg)
}

pub(super) fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}

pub use crate::exchange::venue::symbol_ok;

// Never share an incomplete boundary response with the next retry.
// Only closed(), below, may cache a validated single candle at this edge.
pub(super) async fn window(url: String, end: i64) -> Result<Arc<[u8]>> {
    if end > chrono::Utc::now().timestamp() - 120 {
        return Ok(live_tail(url).await?.into());
    }
    fetch(url, 120).await
}

pub async fn prices(exchange: &str) -> Result<std::collections::BTreeMap<String, f64>> {
    use crate::exchange::public::tickers;
    let venue = exchange.parse()?;
    let body = fetch(tickers::url(venue).into(), 10).await?;
    tickers::decode(venue, &body)
}

pub async fn gate_contract(symbol: &str) -> Result<Value> {
    ensure!(symbol_ok(symbol), "合约名无效");
    let bytes = fetch(format!("{GATE}/contracts/{symbol}"), 15).await?;
    let data: Value = serde_json::from_slice(&bytes)?;
    ensure!(data["name"] == symbol, "合约参数响应不一致");
    Ok(data)
}

pub fn instrument(contract: &Value) -> Result<Instrument> {
    let inst = Instrument {
        exchange: "gate".into(),
        symbol: contract["name"].as_str().context("缺少合约名")?.into(),
        tick_size: number(&contract["order_price_round"]).context("缺少价格步长")?,
        contract_size: number(&contract["quanto_multiplier"]).context("缺少合约面值")?,
        lot_size: if contract["enable_decimal"] == true {
            number(&contract["order_size_min"])
                .context("缺少小数合约步长")?
                .min(1.)
        } else {
            1.
        },
    };
    inst.validate()?;
    Ok(inst)
}

pub fn quote(data: &Value, at: i64) -> Value {
    json!({"ts":at,"mark_price":number(&data["mark_price"]),"last":number(&data["last_price"]),
        "funding_rate":number(&data["funding_rate"]),"next_funding":data["funding_next_apply"],
        "oi":number(&data["position_size"]),"lot_size":number(&data["quanto_multiplier"]),
        "tick_size":number(&data["order_price_round"])})
}

// A boundary read must never cache a not-yet-published bar. Coalesce
// concurrent account requests, retain only verified results for this close.
#[derive(Debug)]
pub(super) struct Unpublished(pub String);
impl std::fmt::Display for Unpublished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} 尚未发布完整收盘行情", self.0)
    }
}
impl std::error::Error for Unpublished {}

/// Distinguish a sparse but valid exchange reply from corrupt data before
/// allowing a live retry or switching a priority channel to its next venue.
pub(super) fn continuous(rows: &[Bar], step: u32, start: i64, end: i64) -> Result<()> {
    let width = i64::from(step);
    ensure!(
        step > 0
            && start >= 0
            && start <= end
            && end <= 253402300799
            && start % width == 0
            && end % width == 0,
        "公开行情边界无效"
    );
    let mut last = start;
    let mut missing = None;
    for &row in rows {
        row.validate(step)?;
        ensure!(row.ts > last && row.ts <= end, "行情时间错位、重复或倒序");
        if row.ts != last + width {
            missing.get_or_insert(last + width);
        }
        last = row.ts;
    }
    if last < end {
        missing.get_or_insert(last + width);
    }
    if let Some(t) = missing {
        return Err(Unpublished(format!(
            "{step} 秒行情未完整收盘，缺少 {}",
            super::replay::readable(t)
        ))
        .into());
    }
    Ok(())
}

fn from_minutes(rows: Vec<Bar>, start: i64, end: i64) -> Result<Option<Bar>> {
    // A missing minute is not a flat candle. Do not fold a partial set,
    // conflicting data or an additional later close.
    match continuous(&rows, 60, start, end) {
        Err(e) if e.is::<Unpublished>() => return Ok(None),
        result => result?,
    }
    let folded = super::tape::aggregate(rows, 60, 300, start, end);
    super::replay::check_range(&folded, 300, start, end)?;
    Ok(folded.first().copied())
}

async fn fetch_close(
    inst: &Instrument,
    feed: &Feed,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Bar> {
    let url = feed.url(start, end);
    for delay in [0, 160, 350, 650, 1200, 1800] {
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let data = match live_tail(url.clone()).await {
            Ok(data) => data,
            Err(e) if temporary(&e) && delay < 1800 => continue,
            Err(e) => return Err(e),
        };
        let rows = feed.decode(&data, start, end)?;
        if !rows.is_empty() {
            super::replay::check_range(&rows, interval, start, end)?;
            return Ok(rows[0]);
        }
        // Wait for the native 5m close first. Only reconstruct on an
        // empty result, never on rejection or conflicting data.
        if interval == 300 && matches!(delay, 160 | 650 | 1800) {
            let minute = Feed::new(inst, 60)?;
            let bytes = match live_tail(minute.url(start, end)).await {
                Ok(bytes) => bytes,
                Err(e) if temporary(&e) && delay < 1800 => continue,
                Err(e) => return Err(e),
            };
            if let Some(bar) = from_minutes(minute.decode(&bytes, start, end)?, start, end)? {
                return Ok(bar);
            }
        }
    }
    Err(Unpublished(format!(
        "{} {} {} 秒线（{}）",
        inst.exchange,
        inst.symbol,
        interval,
        super::replay::readable(end)
    ))
    .into())
}

pub(super) async fn closed(inst: &Instrument, interval: u32, start: i64) -> Result<Bar> {
    checked_close(inst, interval, start, |_| Ok(())).await
}

pub(super) async fn checked_close(
    inst: &Instrument,
    interval: u32,
    start: i64,
    check: impl Fn(Bar) -> Result<()>,
) -> Result<Bar> {
    let end = start + i64::from(interval);
    ensure!(chrono::Utc::now().timestamp() >= end, "K 线尚未收盘");
    let feed = Feed::new(inst, interval)?;
    let key = crate::domain::fingerprint(&(inst, interval, start))?;
    let key = super::feeds::cache_key(key)?;
    cache_close(
        key,
        async {
            let native = async { Ok(vec![fetch_close(inst, &feed, interval, start, end).await?]) };
            Box::pin(super::feeds::candles(
                &feed,
                inst,
                interval,
                start,
                end,
                Box::pin(native),
            ))
            .await?
            .pop()
            .context("缺少已收盘 K 线")
        },
        check,
    )
    .await
}

// A reader with a complete tape may discover a provisional close cached by
// another reader. Evict it under the same per-candle lock. A failed read or
// comparison must leave the next bounded retry free to fetch a fresh value.
async fn cache_close(
    key: String,
    fetch: impl Future<Output = Result<Bar>>,
    check: impl Fn(Bar) -> Result<()>,
) -> Result<Bar> {
    static CLOSED: Mutex<VecDeque<(String, Bar)>> = Mutex::const_new(VecDeque::new());
    let lock = flight(&key);
    let _guard = lock.lock().await;
    {
        let mut pool = CLOSED.lock().await;
        if let Some(i) = pool.iter().position(|(k, _)| k == &key) {
            let bar = pool[i].1;
            if check(bar).is_ok() {
                return Ok(bar);
            }
            pool.remove(i);
        }
    }
    let bar = fetch.await?;
    check(bar)?;
    let mut pool = CLOSED.lock().await;
    if pool.len() >= 512 {
        pool.pop_front();
    }
    pool.push_back((key, bar));
    Ok(bar)
}

pub async fn bars(inst: &Instrument, interval: u32, start: i64, end: i64) -> Result<Vec<Bar>> {
    ensure!(symbol_ok(&inst.symbol), "无效合约");
    super::history::range(inst, interval, start, end).await
}

pub(super) async fn recent(
    inst: &Instrument,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    pages(
        inst,
        Feed::new(inst, interval)?,
        interval,
        start,
        end,
        Read::Recent,
    )
    .await
}

pub(super) async fn historical(
    inst: &Instrument,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    pages(
        inst,
        Feed::history(inst, interval)?,
        interval,
        start,
        end,
        Read::Historical,
    )
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    Recent,
    Historical,
    Replay,
}

pub(super) async fn replay(
    inst: &Instrument,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    pages(
        inst,
        Feed::history(inst, interval)?,
        interval,
        start,
        end,
        Read::Replay,
    )
    .await
}

// Only explicit missing REST pages count as gaps here. Transport fallback is
// confined to the research archive loader, never a live or execution request.
pub(super) fn missing(error: &anyhow::Error) -> bool {
    error.is::<MissingArchive>() || missing_status(error).is_some()
}

fn missing_status(error: &anyhow::Error) -> Option<reqwest::StatusCode> {
    error
        .downcast_ref::<reqwest::Error>()
        .and_then(|e| e.status())
        .filter(|&s| s == reqwest::StatusCode::NOT_FOUND || s == reqwest::StatusCode::GONE)
}

/// A transport error in one of hundreds of historical pages must not
/// discard a whole day. Never retry a ban, a missing file or bad prices.
pub(super) async fn historical_page<T, F: Future<Output = Result<T>>>(
    mut read: impl FnMut() -> F,
) -> Result<T> {
    for pause in [400, 1200] {
        match read().await {
            Err(e) if temporary(&e) => tokio::time::sleep(Duration::from_millis(pause)).await,
            value => return value,
        }
    }
    read().await
}

async fn pages(
    inst: &Instrument,
    feed: Feed,
    interval: u32,
    start: i64,
    end: i64,
    mode: Read,
) -> Result<Vec<Bar>> {
    let mut cursor = start;
    let mut output = vec![];
    let page = feed.page_size() * i64::from(interval);
    ensure!(
        start >= 0 && end >= start && end - start <= i64::from(interval) * 1_100_000,
        "单次历史行情分片过大"
    );
    let mut unavailable = 0;
    while cursor < end {
        let stop = (cursor + page).min(end);
        let read = || window(feed.url(cursor, stop), stop);
        let native = async {
            let body = if mode == Read::Replay {
                historical_page(read).await
            } else {
                read().await
            }?;
            feed.decode(&body, cursor, stop)
        };
        let result = Box::pin(super::feeds::candles(
            &feed,
            inst,
            interval,
            cursor,
            stop,
            Box::pin(native),
        ))
        .await;
        match result {
            Ok(rows) => {
                unavailable = 0;
                output.extend(rows);
            }
            Err(e) if mode != Read::Recent && missing(&e) => unavailable = 0,
            Err(e) if mode == Read::Replay && temporary(&e) => {
                // Two consecutive pages have each exhausted their retries.
                // Let the fallback inspect the remaining gaps, keeping the
                // prefix that this venue already published.
                unavailable += 1;
                if unavailable == 2 {
                    break;
                }
            }
            Err(e) => return Err(e),
        }
        cursor = stop;
    }
    output.sort_unstable_by_key(|r| r.ts);
    ensure!(
        output.windows(2).all(|r| r[0].ts != r[1].ts),
        "公开行情出现重复时间"
    );
    Ok(output)
}

pub(crate) async fn archived_prints(
    db: &crate::storage::Store,
    access: &crate::workspace::Access,
    symbol: &str,
    ts: i64,
    progress: impl FnMut(&str, u64, u64) + Send,
) -> Result<Value> {
    super::history::cache::Cache::open(db, access)
        .await?
        .gate_details(symbol, ts, progress)
        .await
}

/// The exchange may cap a dense page at its oldest or newest trades.
/// Recenter on the selected execution instead of presenting an unrelated
/// end of a truncated page as the full four-minute interval.
pub async fn prints(exchange: &str, symbol: &str, ts: i64) -> Result<Value> {
    use crate::exchange::{public::history::Window, venue::Venue};
    let venue = exchange.parse::<Venue>()?;
    let now = chrono::Utc::now().timestamp();
    ensure!(ts <= now, "逐笔时间在未来");
    let unit = match venue {
        Venue::Gate | Venue::Okx => "张",
        _ => symbol.strip_suffix("_USDT").context("逐笔合约无效")?,
    };
    let mut radius = 120;
    ensure!(
        venue != Venue::Gate
            || !crate::exchange::public::history::gate::archive_only(
                ts.saturating_sub(radius),
                now
            ),
        "超过 Gate 逐笔查询时限，请使用历史归档"
    );
    let mut wider = None;
    let (radius, page) = loop {
        let query = Window::new(venue, symbol, ts, radius)?;
        let bytes = window(query.url(), ts + radius).await?;
        let page = query.decode(&bytes)?;
        if page.rows.is_empty() {
            // A quiet second can sit inside a busy minute. Show the nearest
            // available page and keep its original incomplete flag.
            break wider.unwrap_or((radius, page));
        }
        if !page.truncated || radius == 1 {
            break (radius, page);
        }
        wider = Some((radius, page));
        radius = match radius {
            120 if venue == Venue::Okx => 8,
            120 => 30,
            30 => 5,
            _ => 1,
        };
        tokio::time::sleep(Duration::from_millis(125)).await;
    };
    let complete = !page.truncated && !page.rows.is_empty() && ts + radius <= now;
    Ok(json!({"exchange":venue,"symbol":symbol,"ts":ts,
        "radius":radius,"unit":unit,"aggregated":venue==Venue::Binance,
        "rows":page.rows,"complete":complete}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "only public market data, no credentials"]
    async fn public_trade_detail_follows_report_market() -> Result<()> {
        let stamp = chrono::Utc::now().timestamp() - 600;
        for venue in ["gate", "okx", "bitget", "binance"] {
            let catalog = prices(venue).await?;
            ensure!(
                catalog.len() > 3 && catalog.contains_key("ETH_USDT"),
                "合约目录不完整"
            );
            eprintln!("{venue}: {} perpetual quotes", catalog.len());
            let v = prints(venue, "ETH_USDT", stamp).await?;
            assert_eq!(v["exchange"], venue);
            assert_eq!(v["ts"], stamp);
            let rows = v["rows"].as_array().unwrap();
            let radius = v["radius"].as_i64().unwrap();
            eprintln!(
                "{venue}: {} trades, ±{radius}s, complete={}",
                rows.len(),
                v["complete"]
            );
            assert!(!rows.is_empty());
            assert!(rows.iter().all(|r| {
                ((stamp - radius) * 1000..(stamp + radius) * 1000).contains(&r[0].as_i64().unwrap())
            }));
        }
        Ok(())
    }

    #[test]
    fn missing_close_can_retry_or_switch_but_corrupt_times_and_prices_cannot() -> Result<()> {
        let start = 1_800_000_000;
        let end = start + 300;
        let mut rows: Vec<_> = crate::workbench::tape::sample("ETH_USDT", start, end, 60).collect();
        continuous(&rows, 60, start, end)?;
        rows.remove(1);
        let gap = continuous(&rows, 60, start, end).unwrap_err();
        assert!(super::super::recovery::transient(&gap) && super::super::inputs::unavailable(&gap));
        for invalid in [
            Bar {
                ts: rows[0].ts,
                ..rows[1]
            },
            Bar {
                ts: rows[1].ts + 1,
                ..rows[1]
            },
            Bar {
                close: f64::NAN,
                ..rows[1]
            },
            Bar {
                ts: end + 60,
                ..rows[1]
            },
        ] {
            rows[1] = invalid;
            let err = continuous(&rows, 60, start, end).unwrap_err();
            assert!(
                !super::super::recovery::transient(&err)
                    && !super::super::inputs::unavailable(&err)
            );
        }
        Ok(())
    }

    #[test]
    fn exact_five_minutes_can_replace_delayed_reference_without_inventing_prices() -> Result<()> {
        let start = 1_800_000_000;
        let end = start + 300;
        let mut rows: Vec<_> = crate::workbench::tape::sample("BTC_USDT", start, end, 60).collect();
        let bar = from_minutes(rows.clone(), start, end)?.unwrap();
        assert_eq!(
            (bar.ts, bar.open, bar.close),
            (end, rows[0].open, rows[4].close)
        );
        assert_eq!(bar.volume, rows.iter().map(|b| b.volume).sum::<f64>());
        assert!(from_minutes(rows[1..].to_vec(), start, end)?.is_none());
        rows[2] = rows[1];
        assert!(from_minutes(rows, start, end).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn historical_read_retries_only_transport_failures_and_keeps_the_bound() -> Result<()> {
        let mut reads = 0;
        let found = historical_page(|| {
            reads += 1;
            std::future::ready(if reads < 3 {
                Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into())
            } else {
                Ok(123_u64)
            })
        })
        .await?;
        assert_eq!((reads, found), (3, 123));
        for status in [401, 403, 404, 418, 429, 451] {
            let mut reads = 0;
            let failure = historical_page(|| {
                reads += 1;
                let res: reqwest::Response = axum::http::Response::builder()
                    .status(status)
                    .body("")
                    .unwrap()
                    .into();
                std::future::ready(res.error_for_status().map_err(Into::into))
            })
            .await;
            assert!(failure.is_err());
            assert_eq!(reads, 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn retries_a_temporary_failure_once_only() -> Result<()> {
        let mut count = 0;
        let reply = archive_request(|| {
            count += 1;
            std::future::ready(if count == 1 {
                Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
            } else {
                Ok(vec![1])
            })
        })
        .await?;
        assert_eq!((reply, count), (vec![1], 2));
        let mut count = 0;
        assert!(
            archive_request(|| {
                count += 1;
                std::future::ready(Err(std::io::Error::from(
                    std::io::ErrorKind::ConnectionReset,
                )
                .into()))
            })
            .await
            .is_err()
        );
        assert_eq!(count, 2);
        let mut count = 0;
        assert!(
            archive_request(|| {
                count += 1;
                std::future::ready(Err(anyhow::anyhow!("bad response")))
            })
            .await
            .is_err()
        );
        assert_eq!(count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_provisional_cached_close_cannot_poison_the_next_verified_read() -> Result<()> {
        let key = "provisional-bitget-five-minute-close".to_owned();
        let final_bar = Bar {
            ts: 300,
            open: 100.,
            high: 101.,
            low: 99.,
            close: 100.5,
            volume: 20.,
            ..Default::default()
        };
        let early = Bar {
            close: 100.,
            volume: 18.,
            ..final_bar
        };
        let check = |bar: Bar| {
            ensure!(bar == final_bar, "provisional");
            Ok(())
        };
        cache_close(key.clone(), std::future::ready(Ok(early)), |_| Ok(())).await?;
        assert!(
            cache_close(key.clone(), std::future::ready(Ok(early)), check)
                .await
                .is_err()
        );
        let ready = cache_close(key.clone(), std::future::ready(Ok(final_bar)), check).await?;
        assert_eq!(ready, final_bar);
        let cached = cache_close(key, async { anyhow::bail!("unexpected retry") }, check).await?;
        assert_eq!(cached, final_bar);
        Ok(())
    }

    #[tokio::test]
    async fn shared_missing_archive_is_still_a_gap_not_a_transient_or_empty_candle() {
        let url = "https://coalesce.invalid/missing-month.csv.gz";
        let cached = Cached {
            url: url.into(),
            body: Err(MissingArchive(reqwest::StatusCode::NOT_FOUND)),
            expires: Instant::now() + Duration::from_secs(60),
        };
        assert_eq!(cached.size(), 0);
        CACHE.lock().await.push_back(cached);
        let err = fetch(url.into(), 3600)
            .await
            .unwrap_err()
            .context("daily slice");
        assert!(missing(&err));
        assert!(!temporary(&err));
        CACHE.lock().await.retain(|item| item.url != url);
    }

    #[tokio::test]
    async fn identical_requests_wait_for_the_first_download_and_reuse_its_result() {
        let key = "https://coalesce.invalid/symbol?interval=60";
        let lock = flight(key);
        let guard = lock.lock().await;
        assert!(flight(key).try_lock().is_err());
        assert!(flight("https://coalesce.invalid/other").try_lock().is_ok());
        let reader = tokio::spawn(fetch(key.into(), 20));
        tokio::task::yield_now().await;
        assert!(!reader.is_finished());
        CACHE.lock().await.push_back(Cached {
            url: key.into(),
            body: Ok(Arc::from(&b"cached"[..])),
            expires: Instant::now() + Duration::from_secs(20),
        });
        drop(guard);
        assert_eq!(&*reader.await.unwrap().unwrap(), b"cached");
        CACHE.lock().await.retain(|item| item.url != key);
    }
}
