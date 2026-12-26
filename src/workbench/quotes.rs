//! Unauthenticated, read-only market data. No caller-supplied host, path,
//! credentials or account is forwarded to a venue.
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

const GATE: &str = "https://api.gateio.ws/api/v4/futures/usdt";
static CHANNELS: Semaphore = Semaphore::const_new(4);
static CLIENT: LazyLock<Result<reqwest::Client>> = LazyLock::new(collector::client);
struct Cached {
    url: String,
    body: Arc<[u8]>,
    expires: Instant,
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
    let read = flight(&url);
    let _guard = read.lock().await;
    if let Some(found) = CACHE
        .lock()
        .await
        .iter()
        .find(|row| row.url == url && row.expires > Instant::now())
    {
        return Ok(Arc::clone(&found.body));
    }
    let _slot = CHANNELS.acquire().await?;
    static ARCHIVES: LazyLock<Result<reqwest::Client>> = LazyLock::new(collector::archive_client);
    let file = url.starts_with("https://download.gatedata.org/");
    let client = if file { &ARCHIVES } else { &CLIENT }
        .as_ref()
        .map_err(|e| anyhow::anyhow!("无法初始化行情客户端 {e}"))?;
    let bytes = if file {
        archive_request(|| collector::get(client, &url)).await
    } else {
        collector::get(client, &url).await
    }
    .context("读取交易所公开行情失败")?;
    let body: Arc<[u8]> = Arc::from(bytes);
    let mut cache = CACHE.lock().await;
    let now = Instant::now();
    cache.retain(|row| row.expires > now && row.url != url);
    let mut size: usize = cache.iter().map(|c| c.body.len()).sum();
    while cache.len() >= 96 || size + body.len() > 16 * 1024 * 1024 {
        let Some(row) = cache.pop_front() else { break };
        size -= row.body.len();
    }
    cache.push_back(Cached {
        url,
        body: body.clone(),
        expires: now + Duration::from_secs(ttl),
    });
    Ok(body)
}

fn number(v: &Value) -> Option<f64> {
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

pub async fn gate_prices() -> Result<Value> {
    let body = fetch(format!("{GATE}/tickers"), 10).await?;
    let data: Vec<Value> = serde_json::from_slice(&body)?;
    let mut prices = json!({});
    for row in &data {
        if let Some(sym) = row["contract"].as_str().filter(|s| symbol_ok(s)) {
            prices[sym] = json!(number(&row["last"]));
        }
    }
    Ok(prices)
}

pub async fn gate_symbols() -> Result<Vec<String>> {
    let body = fetch(format!("{GATE}/tickers"), 10).await?;
    let data: Vec<Value> = serde_json::from_slice(&body)?;
    let mut result: Vec<String> = data
        .iter()
        .filter_map(|r| r["contract"].as_str())
        .filter(|s| symbol_ok(s))
        .map(str::to_owned)
        .collect();
    result.sort_unstable();
    result.dedup();
    ensure!(!result.is_empty(), "公开合约列表为空");
    Ok(result)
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

pub(crate) use super::history::research::research_bars;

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

fn from_minutes(rows: Vec<Bar>, start: i64, end: i64) -> Result<Option<Bar>> {
    // A missing minute is not a flat candle. Do not fold a partial set,
    // conflicting data or an additional later close.
    if rows.len() < 5 {
        return Ok(None);
    }
    super::replay::check_range(&rows, 60, start, end)?;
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
    static CLOSED: Mutex<VecDeque<(String, Bar)>> = Mutex::const_new(VecDeque::new());
    let end = start + i64::from(interval);
    ensure!(chrono::Utc::now().timestamp() >= end, "K 线尚未收盘");
    let feed = Feed::new(inst, interval)?;
    let key = crate::domain::fingerprint(&(inst, interval, start))?;
    let lock = flight(&key);
    let _guard = lock.lock().await;
    if let Some((_, bar)) = CLOSED.lock().await.iter().find(|(k, _)| k == &key) {
        return Ok(*bar);
    }
    let bar = fetch_close(inst, &feed, interval, start, end).await?;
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
    pages(Feed::new(inst, interval)?, interval, start, end, false).await
}

pub(super) async fn historical(
    inst: &Instrument,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    pages(Feed::history(inst, interval)?, interval, start, end, true).await
}

// Only explicit missing REST pages count as gaps here. Transport fallback is
// confined to the research archive loader, never a live or execution request.
pub(super) fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<reqwest::Error>()
        .and_then(|e| e.status())
        .is_some_and(|s| s == reqwest::StatusCode::NOT_FOUND || s == reqwest::StatusCode::GONE)
}

async fn pages(
    feed: Feed,
    interval: u32,
    start: i64,
    end: i64,
    allow_gaps: bool,
) -> Result<Vec<Bar>> {
    let mut cursor = start;
    let mut output = vec![];
    let page = feed.page_size() * i64::from(interval);
    ensure!(
        start >= 0 && end >= start && end - start <= i64::from(interval) * 1_100_000,
        "单次历史行情分片过大"
    );
    while cursor < end {
        let stop = (cursor + page).min(end);
        match window(feed.url(cursor, stop), stop).await {
            Ok(body) => output.extend(feed.decode(&body, cursor, stop)?),
            Err(e) if allow_gaps && missing(&e) => {}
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

pub async fn prints(symbol: &str, ts: i64) -> Result<Value> {
    ensure!(
        symbol_ok(symbol) && (1_500_000_000..253402300000).contains(&ts),
        "无效逐笔查询"
    );
    let bytes = fetch(
        format!(
            "{GATE}/trades?contract={symbol}&from={}&to={}&limit=1000",
            ts - 120,
            ts + 120
        ),
        120,
    )
    .await?;
    let trades: Vec<Value> = serde_json::from_slice(&bytes)?;
    let mut rows = vec![];
    for t in &trades {
        let Some(ms) =
            number(&t["create_time_ms"]).or_else(|| number(&t["create_time"]).map(|n| n * 1000.))
        else {
            continue;
        };
        let (Some(price), Some(size)) = (number(&t["price"]), number(&t["size"])) else {
            continue;
        };
        if (ms / 1000. - ts as f64).abs() <= 120. && price > 0. && size != 0. {
            rows.push((ms as i64, price, size, t["id"].to_string()));
        }
    }
    rows.sort_by_key(|r| r.0);
    let complete = trades.len() < 1000 && rows.len() == trades.len() && !rows.is_empty();
    Ok(json!({"exchange":"gate","symbol":symbol,"ts":ts,"rows":rows,"complete":complete}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            body: Arc::from(&b"cached"[..]),
            expires: Instant::now() + Duration::from_secs(20),
        });
        drop(guard);
        assert_eq!(&*reader.await.unwrap().unwrap(), b"cached");
        CACHE.lock().await.retain(|item| item.url != key);
    }
}
