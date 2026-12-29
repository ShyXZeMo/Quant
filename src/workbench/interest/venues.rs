//! Venue-specific wire formats. Convert to single-sided base units before
//! crossing the API boundary. A lot increment is not a contract multiplier.
use super::{Cache, DAY, STEP, interest, quotes};
use crate::{
    exchange::venue::Venue,
    market::OpenInterest,
    workbench::{contracts, replay::readable},
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::Value;

// Gate requires the start of each statistics bucket to be within 180 days.
// OKX retains at most 1,440 snapshots at the five-minute resolution.
pub(super) fn rolling_limit(venue: Venue, now: i64) -> Option<i64> {
    match venue {
        Venue::Gate => Some(now - 180 * DAY + STEP),
        Venue::Okx => Some(now.div_euclid(STEP) * STEP - 1439 * STEP),
        Venue::Bitget | Venue::Binance => None,
    }
}

async fn page(url: String, end: i64) -> Result<Value> {
    let raw = quotes::historical_page(|| quotes::window(url.clone(), end)).await?;
    Ok(serde_json::from_slice(&raw)?)
}

fn millis(field: &Value) -> Result<i64> {
    let ms = field
        .as_i64()
        .or_else(|| field.as_str()?.parse().ok())
        .context("缺少持仓量时间戳")?;
    ensure!(
        ms >= 0 && ms % (STEP * 1000) == 0,
        "持仓量时间戳未对齐 5 分钟"
    );
    Ok(ms / 1000)
}

fn point(ts: i64, field: &Value, scale: f64) -> Result<OpenInterest> {
    Ok(OpenInterest {
        ts,
        value: quotes::number(field).context("持仓量缺少有效的数量")? * scale,
        visible_at: None,
    })
}

pub(in crate::workbench) fn binance_rows(
    data: &Value,
    symbol: &str,
    lo: i64,
    hi: i64,
) -> Result<Vec<OpenInterest>> {
    let items = data.as_array().context("币安持仓量历史响应无效")?;
    ensure!(items.len() <= 500, "币安持仓量响应超出范围");
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let ts = millis(&item["timestamp"])?;
        ensure!(
            item["symbol"] == symbol && (lo..=hi).contains(&ts),
            "币安持仓量合约或时间错误"
        );
        rows.push(point(ts, &item["sumOpenInterest"], 1.)?);
    }
    rows.sort_unstable_by_key(|r| r.ts);
    Ok(rows)
}

pub(super) async fn binance(
    symbol: &str,
    lo: i64,
    hi: i64,
    now: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let contract = Venue::Binance.contract(symbol)?;
    binance_window(
        lo,
        hi,
        now,
        |day| interest::day(cache, &contract, day),
        |from, until| {
            Box::pin(crate::workbench::feeds::interest(
                Venue::Binance,
                symbol,
                from,
                until,
                Box::pin(binance_rest(&contract, from, until)),
            ))
        },
    )
    .await
}

async fn binance_window<D, R>(
    lo: i64,
    hi: i64,
    now: i64,
    archive: impl Fn(i64) -> D + Sync,
    recent: impl Fn(i64, i64) -> R + Sync,
) -> Result<Vec<OpenInterest>>
where
    D: Future<Output = Result<Vec<OpenInterest>>>,
    R: Future<Output = Result<Vec<OpenInterest>>>,
{
    // Yesterday's metrics become available partway through the next UTC
    // day. Use them as soon as published. An observation at 00:00 belongs
    // to the new metrics file, unlike a candle closing at that instant.
    let cut = now.div_euclid(DAY) * DAY;
    let mut rows = vec![];
    if lo < cut {
        let days = (lo / DAY..=hi.min(cut - 1) / DAY).map(|i| i * DAY);
        let mut pending = stream::iter(days)
            .map(async |day| match archive(day).await {
                Err(e) if day >= cut - 27 * DAY && quotes::missing(&e) => {
                    recent(day.max(lo), (day + DAY - STEP).min(hi)).await
                }
                result => result.with_context(|| format!("读取币安持仓量日归档 {}", readable(day))),
            })
            .buffered(3);
        while let Some(block) = pending.try_next().await? {
            rows.extend(block.into_iter().filter(|v| (lo..=hi).contains(&v.ts)))
        }
    }
    if hi >= cut {
        rows.extend(recent(lo.max(cut), hi).await?);
    }
    Ok(rows)
}

pub(in crate::workbench) async fn binance_rest(
    contract: &str,
    mut start: i64,
    hi: i64,
) -> Result<Vec<OpenInterest>> {
    let mut rows = vec![];
    while start <= hi {
        let end = hi.min(start + 499 * STEP);
        let url = format!(
            "https://fapi.binance.com/futures/data/openInterestHist?symbol={contract}&period=5m&startTime={}&endTime={}&limit=500",
            start * 1000,
            end * 1000 + 1
        );
        let data = page(url, end).await?;
        rows.extend(binance_rows(&data, contract, start, end)?);
        start = end + STEP;
    }
    Ok(rows)
}

// Gate labels a statistics bucket by its START and can revise the active
// bucket. A completed 5m bucket ends with the minute at start + 240.
// At the publication edge request that exact minute, never an interim 5m row.
fn gate_rows(data: &Value, size: f64, span: i64, lo: i64, hi: i64) -> Result<Vec<OpenInterest>> {
    let items = data.as_array().context("Gate 合约统计响应无效")?;
    ensure!(items.len() <= 1002, "Gate 持仓量响应超出范围");
    let mut rows = Vec::with_capacity(items.len());
    for row in items {
        let start = row["time"].as_i64().context("Gate 合约统计缺少时间")?;
        ensure!(start >= 0 && start % span == 0, "Gate 持仓量时间未对齐");
        let ts = start.checked_add(span).context("Gate 持仓量时间无效")?;
        // Gate may include extra buckets past the requested page.
        if (lo..=hi).contains(&ts) {
            // contract_stats.open_interest is both sides in contracts.
            // position_size in the contract spec counts only the long side.
            rows.push(point(ts, &row["open_interest"], size * 0.5)?);
        }
    }
    rows.sort_unstable_by_key(|r| r.ts);
    Ok(rows)
}

pub(in crate::workbench) async fn gate(
    symbol: &str,
    gate_size: Option<f64>,
    lo: i64,
    hi: i64,
    now: i64,
) -> Result<Vec<OpenInterest>> {
    let name = Venue::Gate.contract(symbol)?;
    let size = if let Some(size) = gate_size {
        size
    } else {
        contracts::instrument(Venue::Gate, symbol)
            .await?
            .contract_size
    };
    let url = format!("{}/contract_stats?contract={name}", quotes::GATE);
    let edge = hi > now - STEP;
    let last = if edge { hi - STEP } else { hi };
    let mut cursor = lo;
    let mut out = vec![];
    while cursor <= last {
        // Align closed interior pages to a fixed UTC grid, so sliding
        // warm-ups share URLs and an in-flight read across accounts.
        let end = last.min((cursor.div_euclid(1000 * STEP) + 1) * 1000 * STEP - STEP);
        let limit = (end - cursor) / STEP + 1;
        let data = page(
            format!("{url}&interval=5m&from={}&limit={limit}", cursor - STEP),
            end,
        )
        .await?;
        out.extend(gate_rows(&data, size, STEP, cursor, end)?);
        cursor = end + STEP;
    }
    if edge {
        let data = page(format!("{url}&interval=1m&from={}&limit=1", hi - 60), now).await?;
        out.extend(gate_rows(&data, size, 60, hi, hi)?);
    }
    Ok(out)
}

fn okx_rows(data: &Value, lo: i64, hi: i64) -> Result<Vec<OpenInterest>> {
    ensure!(data["code"] == "0", "OKX 合约持仓量请求失败");
    let items = data["data"].as_array().context("OKX 持仓量响应无效")?;
    ensure!(items.len() <= 100, "OKX 持仓量响应超出范围");
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let ts = millis(&item[0])?;
        ensure!(ts <= hi, "OKX 持仓量分页时间错误");
        if ts >= lo {
            // [ts, oi (contracts), oiCcy (base), oiUsd]
            out.push(point(ts, &item[2], 1.)?);
        }
    }
    out.sort_unstable_by_key(|r| r.ts);
    Ok(out)
}

pub(in crate::workbench) async fn okx(symbol: &str, lo: i64, hi: i64) -> Result<Vec<OpenInterest>> {
    let id = Venue::Okx.contract(symbol)?;
    let mut end = hi;
    let mut out = vec![];
    while end >= lo {
        let url = format!(
            "https://openapi.okx.com/api/v5/rubik/stat/contracts/open-interest-history?instId={id}&period=5m&end={}&limit=100",
            end * 1000 + 1
        );
        let data = page(url, end).await?;
        let rows = okx_rows(&data, lo, end)?;
        let Some(first) = rows.first() else {
            ensure!(
                end == hi && lo == hi && hi > chrono::Utc::now().timestamp() - 120,
                "OKX 无法覆盖 {} 的持仓量，请缩短区间。5 分钟接口仅保留最近 1,440 个快照",
                readable(end)
            );
            break;
        };
        end = first.ts - STEP;
        out.extend(rows.into_iter().rev());
    }
    out.reverse();
    Ok(out)
}

fn bitget_rows(data: &Value, id: &str) -> Result<Vec<OpenInterest>> {
    ensure!(data["code"] == "00000", "Bitget 合约持仓量请求失败");
    let items = data["data"]["list"]
        .as_array()
        .context("Bitget 持仓量响应无效")?;
    ensure!(!items.is_empty(), "Bitget 没有返回已发布的持仓量");
    ensure!(items.len() <= 2000, "Bitget 持仓量响应超出范围");
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        ensure!(item["symbol"] == id, "Bitget 持仓量合约不匹配");
        let ts = millis(&item["timestamp"])?;
        out.push(point(ts, &item["oneSideOpenInterest"], 1.)?);
    }
    out.sort_unstable_by_key(|r| r.ts);
    OpenInterest::validate(&out)?;
    Ok(out)
}

fn bitget_range(mut rows: Vec<OpenInterest>, lo: i64, hi: i64) -> Result<Vec<OpenInterest>> {
    let earliest = rows.first().context("Bitget 没有返回已发布的持仓量")?.ts;
    ensure!(
        earliest <= lo,
        "Bitget 的 5 分钟持仓量从 {} 起可用，未覆盖含预热的起点 {}。请缩短区间或使用离线快照",
        readable(earliest),
        readable(lo)
    );
    rows.retain(|r| (lo..=hi).contains(&r.ts));
    Ok(rows)
}

pub(super) async fn bitget_window(symbol: &str, hi: i64) -> Result<Vec<OpenInterest>> {
    let id = Venue::Bitget.contract(symbol)?;
    // The public endpoint returns a rolling window without historical paging.
    let url =
        format!("https://api.bitget.com/api/v3/market/open-interest-history?symbol={id}&period=5m");
    let data = page(url, hi).await?;
    bitget_rows(&data, &id)
}

pub(in crate::workbench) async fn bitget(
    symbol: &str,
    lo: i64,
    hi: i64,
) -> Result<Vec<OpenInterest>> {
    bitget_range(bitget_window(symbol, hi).await?, lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn binance_uses_published_yesterday_and_never_carries_it_into_today() -> Result<()> {
        let today = 20000 * DAY;
        let now = today + 3600;
        let qty = |ts| OpenInterest {
            ts,
            value: 12.,
            visible_at: None,
        };
        let yesterday = |day| {
            assert_eq!(day, today - DAY);
            std::future::ready(Ok(vec![qty(day), qty(today - STEP)]))
        };
        let blocked = |_, _| std::future::ready(Err(anyhow::anyhow!("HTTP 451")));
        let last = today - STEP;
        let rows = binance_window(last, last, now, yesterday, blocked).await?;
        assert_eq!(rows, [qty(last)]);
        let mixed = binance_window(last, today, now, yesterday, |from, to| {
            assert_eq!((from, to), (today, today));
            std::future::ready(Ok(vec![qty(today)]))
        })
        .await?;
        assert_eq!(mixed, [qty(last), qty(today)]);
        let denied = binance_window(last, today, now, yesterday, blocked)
            .await
            .unwrap_err();
        assert_eq!(denied.to_string(), "HTTP 451");
        Ok(())
    }

    #[tokio::test]
    async fn binance_only_substitutes_a_missing_recent_file_with_the_same_contract_api() {
        let now = 20000 * DAY;
        let yesterday = now - DAY;
        let older = now - 28 * DAY;
        for (status, day, fallback) in [
            (404, yesterday, true),
            (404, older, false),
            (451, yesterday, false),
            (429, yesterday, false),
        ] {
            let result = binance_window(
                day,
                day + STEP,
                now,
                |_| {
                    let r: reqwest::Response = axum::http::Response::builder()
                        .status(status)
                        .body("")
                        .unwrap()
                        .into();
                    std::future::ready(Err(r.error_for_status_ref().unwrap_err().into()))
                },
                |start, end| {
                    assert!(fallback);
                    assert_eq!((start, end), (day, day + STEP));
                    std::future::ready(Ok(vec![]))
                },
            )
            .await;
            assert_eq!(result.is_ok(), fallback);
        }
    }

    #[test]
    fn binance_uses_quantity_and_checks_symbol_and_clock() -> Result<()> {
        let mut data = json!([{"symbol":"BTCUSDT","timestamp":300000,"sumOpenInterest":"12.3","sumOpenInterestValue":"300000"}]);
        let rows = binance_rows(&data, "BTCUSDT", 300, 600)?;
        assert_eq!(rows[0].value, 12.3);
        assert!(binance_rows(&data, "ETHUSDT", 300, 600).is_err());
        assert!(binance_rows(&data, "BTCUSDT", 600, 900).is_err());
        data[0]["sumOpenInterest"] = Value::Null;
        assert!(binance_rows(&data, "BTCUSDT", 300, 600).is_err());
        Ok(())
    }

    #[test]
    fn gate_uses_contract_face_value_and_closed_windows_only() -> Result<()> {
        let payload = json!([
            {"time":600,"open_interest":"999"},
            {"time":0,"open_interest":"1200.4","open_interest_usd":99},
            {"time":300,"open_interest":1300}
        ]);
        let r = gate_rows(&payload, 0.01, 300, 300, 600)?;
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].ts, r[1].ts), (300, 600));
        assert!((r[0].value - 6.002).abs() < 1e-9);
        assert_eq!(r[1].value, 6.5);
        let minute = json!([{"time":540,"open_interest":1300},{"time":600,"open_interest":4000}]);
        assert_eq!(gate_rows(&minute, 0.01, 60, 600, 600)?, r[1..]);
        assert!(
            gate_rows(
                &json!([{"time":0,"open_interest_usd":99}]),
                1.,
                300,
                300,
                300
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn okx_and_bitget_ignore_contract_counts_and_notional() -> Result<()> {
        let ok = json!({"code":"0","data":[["600000","1400","14","616000"],["300000","1200","12","528000"]]});
        let bg = json!({"code":"00000","data":{"list":[
            {"symbol":"BTCUSDT","timestamp":300000,"openInterest":"24","oneSideOpenInterest":"12","openInterestValue":"1056000"},
            {"symbol":"BTCUSDT","timestamp":"600000","oneSideOpenInterest":"14"}
        ]}});
        let x = okx_rows(&ok, 300, 600)?;
        assert_eq!(x[0].value, 12.);
        let rows = bitget_rows(&bg, "BTCUSDT")?;
        assert_eq!(x, rows);
        assert!(bitget_rows(&bg, "ETHUSDT").is_err());
        assert!(bitget_range(rows, 0, 600).is_err());
        let empty = json!({"code":"00000","data":{"list":[]}});
        assert!(bitget_rows(&empty, "BTCUSDT").is_err());
        assert!(okx_rows(&ok, 300, 300).is_err());
        assert!(millis(&json!("300001")).is_err());
        assert!(okx_rows(&json!({"code":"0","data":[["300000",2]]}), 300, 300).is_err());
        Ok(())
    }
}
