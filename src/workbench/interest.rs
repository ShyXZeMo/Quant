//! Public open interest has its own UTC observation clock. It is snapshotted
//! with each job. Backtesting and resuming the snapshot require no network.
use super::{
    history::cache::{Cache, interest},
    quotes,
    tape::Source,
};
use crate::{
    config::Job, domain::Instrument, exchange::venue::Venue, market::OpenInterest,
    strategy::Library,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::Value;

const STEP: i64 = 300;
const DAY: i64 = 86400;

fn decode(raw: &[u8], symbol: &str, lo: i64, hi: i64) -> Result<Vec<OpenInterest>> {
    let data: Vec<Value> = serde_json::from_slice(raw).context("币安持仓量历史响应无效")?;
    ensure!(data.len() <= 500, "持仓量响应超出范围");
    let mut rows = Vec::with_capacity(data.len());
    for item in data {
        let ms = item["timestamp"].as_i64().context("持仓量缺少时间")?;
        let ts = ms / 1000;
        ensure!(
            item["symbol"] == symbol && ms % 1000 == 0 && (lo..=hi).contains(&ts),
            "持仓量合约、时间或精度错误"
        );
        let v = &item["sumOpenInterest"];
        let value = v
            .as_f64()
            .or_else(|| v.as_str()?.parse().ok())
            .context("持仓量缺少合约数量 sumOpenInterest")?;
        rows.push(OpenInterest {
            ts,
            value,
            visible_at: None,
        });
    }
    rows.sort_unstable_by_key(|r| r.ts);
    OpenInterest::validate(&rows)?;
    Ok(rows)
}

pub(super) fn check(rows: &[OpenInterest], lo: i64, hi: i64, now: i64) -> Result<()> {
    let mut t = lo;
    for row in rows {
        ensure!(
            row.ts == t,
            "币安持仓量中断于 {}，不进行插值或跨所替换",
            super::replay::readable(t)
        );
        t += STEP;
    }
    if t <= hi {
        // The timestamp of the very last bucket may precede its publication.
        // An unobserved value stays unknown. The next update can publish it
        // for lagged readers but must never rewrite a previous decision.
        if t == hi && t > now - 120 {
            return Ok(());
        }
        return Err(
            quotes::Unpublished(format!("币安持仓量（{}）", super::replay::readable(t))).into(),
        );
    }
    Ok(())
}

async fn read(symbol: &str, lo: i64, hi: i64, cache: Option<&Cache>) -> Result<Vec<OpenInterest>> {
    if lo > hi {
        return Ok(vec![]);
    }
    let now = Utc::now().timestamp();
    ensure!(
        lo >= 0 && hi <= now && hi - lo <= STEP * 1_100_000,
        "持仓量查询区间无效或过长"
    );
    let contract = Venue::Binance.contract(symbol)?;
    let cut = (now / DAY - 27) * DAY;
    let mut rows = vec![];
    if lo < cut {
        let days = (lo / DAY..=hi.min(cut - 1) / DAY).map(|i| i * DAY);
        let contract = &contract;
        let mut pending = stream::iter(days)
            .map(|day| async move {
                interest::day(cache, contract, day).await.with_context(|| {
                    format!(
                        "读取 {contract} 的持仓量日归档 {}",
                        super::replay::readable(day)
                    )
                })
            })
            .buffered(3);
        while let Some(block) = pending.try_next().await? {
            rows.extend(block.into_iter().filter(|v| (lo..=hi).contains(&v.ts)))
        }
    }
    let mut start = lo.max(cut);
    while start <= hi {
        let end = hi.min(start + 499 * STEP);
        let url = format!(
            "https://fapi.binance.com/futures/data/openInterestHist?symbol={contract}&period=5m&startTime={}&endTime={}&limit=500",
            start * 1000,
            end * 1000 + 1
        );
        let data = quotes::historical_page(|| quotes::window(url.clone(), end)).await?;
        rows.extend(decode(&data, &contract, start, end)?);
        start = end + STEP;
    }
    OpenInterest::validate(&rows)?;
    check(&rows, lo, hi, now)?;
    Ok(rows)
}

pub(crate) fn supported(public: bool, exchange: &str, lib: &Library) -> Result<()> {
    ensure!(
        !lib.uses_open_interest() || (public && exchange == "binance"),
        "策略使用合约持仓量，请选择币安 U 本位公开行情，或在离线任务中提供 data.open_interest"
    );
    Ok(())
}

pub(crate) async fn collect(
    source: &Source,
    inst: &Instrument,
    lib: &Library,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let Some(delay) = lib.interest_delays().max() else {
        return Ok(vec![]);
    };
    supported(matches!(source, Source::Public), &inst.exchange, lib)?;
    let lo = (start.div_euclid(STEP) + 1) * STEP - i64::from(delay);
    let hi = end.div_euclid(STEP) * STEP;
    let rows = read(&inst.symbol, lo, hi, cache).await?;
    ensure!(!rows.is_empty(), "行情区间没有已发布的持仓量");
    Ok(rows)
}

/// Advance the immutable observed prefix. Never fetch on sub-minute ticks or
/// when a strategy does not use this source.
pub(super) async fn next(
    job: &Job,
    inst: &Instrument,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let Some(previous) = job.data.open_interest.last() else {
        return Ok(vec![]);
    };
    ensure!(
        inst.exchange == "binance" && inst.symbol == job.strategy.symbol,
        "持仓量来源与策略合约不匹配"
    );
    let hi = end.div_euclid(STEP) * STEP;
    if hi <= start {
        return Ok(vec![]);
    }
    let mut rows = read(&inst.symbol, previous.ts + STEP, hi, cache).await?;
    for row in &mut rows {
        if row.ts <= start {
            row.visible_at = Some(start + 1)
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_substitute_notional_or_backfill_an_earlier_gap() {
        let data = r#"[{"symbol":"BTCUSDT","timestamp":300000,"sumOpenInterest":"12.3","sumOpenInterestValue":"300000"}]"#;
        let rows = decode(data.as_bytes(), "BTCUSDT", 300, 600).unwrap();
        assert_eq!(rows[0].value, 12.3);
        assert!(decode(data.as_bytes(), "ETHUSDT", 300, 600).is_err());
        assert!(
            decode(
                data.replace("sumOpenInterest", "x").as_bytes(),
                "BTCUSDT",
                300,
                600
            )
            .is_err()
        );
        assert!(check(&rows, 300, 600, 605).is_ok());
        assert!(check(&rows, 0, 600, 605).is_err());
        assert!(check(&rows, 300, 600, 900).is_err());
        assert!(check(&rows, 300, 900, 905).is_err());
    }
    #[tokio::test]
    #[ignore = "read-only verified Binance daily archive and recent public REST observation"]
    async fn public_quantity_archive_and_rest() -> Result<()> {
        let now = Utc::now().timestamp();
        let day = (now / DAY - 40) * DAY;
        let past = read("BTC_USDT", day, day + DAY - STEP, None).await?;
        assert_eq!(past.len(), 288);
        let end = (now / STEP - 1) * STEP;
        let recent = read("ETH_USDT", end - 501 * STEP, end, None).await?;
        assert_eq!(recent.len(), 502);
        assert!(past.iter().chain(&recent).all(|v| v.value > 0.));
        Ok(())
    }
}
