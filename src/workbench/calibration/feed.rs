//! Public observations for incremental calibration only. No signed client,
//! API keys, account, order or sample-feed fallback. New 10s observations
//! cannot be inserted into an immutable tick-verified historical report.
pub(super) mod klines;
use super::{
    Compiled,
    dataset::{Index, Market},
};
use crate::{
    domain::{Bar, Instrument},
    exchange::public::Feed,
    learning::PriceModel,
    workbench::{cross, quotes},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedSpec {
    pub trade_volume: f64,
    pub source_volume: f64,
    pub price_venue: Option<String>,
}

pub(super) struct Batch {
    pub start: i64,
    pub bars: Vec<Bar>,
    pub marks: Vec<Bar>,
    pub funding: Vec<(i64, f64)>,
}
fn contract(symbol: &str, venue: &str, volume: f64) -> Result<Instrument> {
    ensure!(quotes::symbol_ok(symbol), "公开合约代码无效");
    let inst = Instrument {
        symbol: symbol.to_owned(),
        exchange: venue.into(),
        tick_size: 0.01,
        lot_size: volume,
        contract_size: volume,
    };
    inst.validate()?;
    Ok(inst)
}
fn complete(rows: &[Bar], step: i64, start: i64, end: i64) -> Result<()> {
    ensure!(
        end >= start && start % step == 0 && end % step == 0,
        "公开行情边界无效"
    );
    ensure!(
        rows.len() as i64 == (end - start) / step
            && rows
                .iter()
                .enumerate()
                .all(|(i, b)| b.ts == start + (i as i64 + 1) * step),
        "{} 秒行情未完整收盘，保留上次校准",
        step
    );
    Ok(())
}
async fn range(inst: &Instrument, step: u32, start: i64, end: i64) -> Result<Vec<Bar>> {
    if start == end {
        return Ok(Vec::new());
    }
    let source = || format!("{} {} {} 秒行情未就绪", inst.exchange, inst.symbol, step);
    if end - start == i64::from(step) && start % i64::from(step) == 0 {
        // As in the ordinary close clock, a late native 5m can be
        // reconstructed only from all five verified same-contract minutes.
        return Ok(vec![
            quotes::closed(inst, step, start)
                .await
                .with_context(source)?,
        ]);
    }
    let rows = quotes::recent(inst, step, start, end)
        .await
        .with_context(source)?;
    complete(&rows, i64::from(step), start, end).with_context(source)?;
    Ok(rows)
}
async fn marks(inst: &Instrument, start: i64, end: i64) -> Result<Vec<Bar>> {
    let feed = Feed::new(inst, 10)?;
    let mut cursor = start;
    let mut rows = vec![];
    while cursor < end {
        let to = (cursor + feed.page_size() * 10).min(end);
        let url = feed
            .url(cursor, to)
            .replace("?contract=", "?contract=mark_");
        let body = quotes::window(url, to).await?;
        rows.extend(feed.decode(&body, cursor, to)?);
        cursor = to;
    }
    complete(&rows, 10, start, end)?;
    Ok(rows)
}
// The schedule can roll before the historical rate is published. In
// either order require a row for the actual boundary, never the forecast.
#[derive(Debug, PartialEq)]
enum FundingWindow {
    Between,
    History,
    Due(i64),
}
fn funding_window(contract: &Value, start: i64, end: i64) -> Result<FundingWindow> {
    let next = contract["funding_next_apply"]
        .as_f64()
        .context("缺少下次结算时间")?;
    let period = contract["funding_interval"]
        .as_i64()
        .context("缺少资金费周期")?;
    ensure!(
        next.fract() == 0.
            && (1.0..=253402300799.).contains(&next)
            && (1..=86400).contains(&period),
        "资金费计划无效"
    );
    let next = next as i64;
    let last = if next <= end { next } else { next - period };
    Ok(if start < last && last <= end {
        FundingWindow::Due(last)
    } else if next > end && start >= next - period {
        FundingWindow::Between
    } else {
        FundingWindow::History
    })
}

async fn rates(inst: &Instrument, start: i64, end: i64) -> Result<Vec<(i64, f64)>> {
    let contract = quotes::gate_contract(&inst.symbol).await?;
    let expected = match funding_window(&contract, start, end)? {
        FundingWindow::Between => return Ok(vec![]),
        FundingWindow::Due(t) => Some(t),
        FundingWindow::History => None,
    };
    let url = format!(
        "https://api.gateio.ws/api/v4/futures/usdt/funding_rate?contract={}&limit=50",
        inst.symbol
    );
    // A minute-long cache could hide the settlement at the exact
    // boundary and never expose it to the next open-left interval.
    let raw = quotes::fetch(url, if expected.is_some() { 1 } else { 3 }).await?;
    let list: Vec<Value> = serde_json::from_slice(&raw)?;
    let mut out = Vec::new();
    let mut covered = false;
    for item in list {
        let t = item["t"].as_i64().context("资金费率缺少结算时点")?;
        let rate = item["r"]
            .as_f64()
            .or_else(|| item["r"].as_str()?.parse().ok())
            .context("资金费率无效")?;
        ensure!((-1.0..=1.0).contains(&rate), "资金费率越界");
        if t <= start {
            covered = true;
        }
        if t > start && t <= end {
            out.push((t, rate));
        }
    }
    out.sort_by_key(|x| x.0);
    ensure!(
        covered && out.windows(2).all(|v| v[0].0 < v[1].0),
        "资金费率未覆盖更新区间或重复"
    );
    if let Some(due) = expected {
        ensure!(
            out.iter().any(|(t, _)| *t == due),
            "本期资金费尚未发布，不能跳过该次结算"
        );
    }
    Ok(out)
}
fn last<const N: usize>(rows: &[[f64; N]], start: i64) -> i64 {
    rows.last().map_or(start, |r| r[0] as i64)
}
fn quote(b: Bar) -> [f64; 5] {
    [b.ts as f64, b.open, b.high, b.low, b.close]
}
async fn prices(
    index: &Index,
    m: &mut Market,
    spec: &FeedSpec,
    start: i64,
    until: i64,
    delay: u32,
) -> Result<()> {
    ensure!(
        spec.price_venue.as_deref() == Some("binance"),
        "数据源尚未启用组合价格的增量行情"
    );
    let main = contract(&index.symbol, "binance", 1.)?;
    let peer = contract(
        index.reference.as_ref().context("缺少计价参照")?,
        "binance",
        1.,
    )?;
    let from = start - i64::from(delay);
    let five = from / 300 * 300 - 289 * 300;
    let to = until / 300 * 300;
    let (a, b, c) = tokio::try_join!(
        range(&main, 300, last(&m.asset, five), to),
        range(&peer, 300, last(&m.relative, five), to),
        range(
            &main,
            60,
            last(&m.minute, from / 60 * 60 - 12 * 60),
            until / 60 * 60
        )
    )?;
    m.asset.extend(a.into_iter().map(quote));
    m.relative.extend(b.into_iter().map(quote));
    m.minute.extend(c.into_iter().map(quote));
    let feed = Feed::new(&main, 300)?;
    let mut cursor = last(&m.quoted, five);
    while cursor < to {
        let hi = (cursor + feed.page_size() * 300).min(to);
        let url = feed.url(cursor, hi).replace(
            "https://fapi.binance.com/fapi/v1/",
            "https://api.binance.com/api/v3/",
        );
        let raw = quotes::window(url, hi).await?;
        let rows = feed.decode(&raw, cursor, hi)?;
        complete(&rows, 300, cursor, hi).context("组合价格的现货收盘尚未发布")?;
        m.quoted.extend(rows.into_iter().map(quote));
        cursor = hi;
    }
    Ok(())
}

async fn cross_market(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    start: i64,
    until: i64,
) -> Result<()> {
    let Some(name) = &c.recipe.screen.reference else {
        return Ok(());
    };
    let reference = contract(name, &index.venue, 1.)?;
    let main = contract(&index.symbol, &index.venue, 1.)?;
    let left = start / 300 * 300 - 50 * 300;
    let from = last(&m.main, left);
    m.main.extend(
        m.five
            .iter()
            .filter(|r| r[0] > from as f64)
            .map(|b| [b[0], b[4]]),
    );
    let candles = range(&reference, 300, last(&m.peer, left), until / 300 * 300).await?;
    m.peer
        .extend(candles.into_iter().map(|b| [b.ts as f64, b.close]));
    if c.recipe.screen.basis.is_some() {
        let begin = start / 3600 * 3600 - 3600;
        let to = until / 3600 * 3600;
        let (a, b) = tokio::try_join!(
            cross::spot(&main, last(&m.spot, begin), to),
            cross::spot(&reference, last(&m.other, begin), to)
        )?;
        m.spot.extend(a.into_iter().map(|(t, v)| [t as f64, v]));
        m.other.extend(b.into_iter().map(|(t, v)| [t as f64, v]));
    }
    Ok(())
}

/// The finest public observation expires quickly. Missing intervals are
/// accounted for explicitly. Older verified data is never re-dated.
pub(super) async fn gather(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    previous: i64,
    until: i64,
) -> Result<Batch> {
    let cfg = index.refresh.as_ref().context("此数据源未开通增量行情")?;
    ensure!(
        index.venue == "gate" && index.interval == 10,
        "该数据源没有对应的增量采样器"
    );
    ensure!(until > previous && until % 10 == 0, "未到下一个收盘时点");
    let start = if until - previous > 94000 {
        (until - 86400) / 300 * 300
    } else {
        previous
    };
    if start > previous {
        *m = Market::default();
    }
    let inst = contract(&index.symbol, "gate", cfg.trade_volume)?;
    let base = contract(&index.symbol, "gate", cfg.source_volume)?;
    let warmup = i64::try_from(c.plan.strategy.warmup.max(c.plan.strategy.clean_warmup))? + 64;
    let period = i64::from(c.plan.strategy.period_secs);
    let preload = if start > previous {
        ((warmup * period / 300).max(600) + 24).min(9400)
    } else {
        60
    };
    ensure!(
        start == previous || warmup * period / 300 <= preload,
        "预热超过公开行情覆盖范围"
    );
    let first = last(&m.five, start / 300 * 300 - preload * 300);
    let (bars, marks, funding, five) = tokio::try_join!(
        range(&inst, 10, start, until),
        marks(&inst, start - 10, until),
        rates(&inst, start, until),
        range(&base, 300, first, until / 300 * 300)
    )?;
    m.five.extend(
        five.into_iter()
            .map(|b| [b.ts as f64, b.open, b.high, b.low, b.close, b.volume]),
    );
    cross_market(index, c, m, start, until).await?;
    if let Some(PriceModel::Ensemble { delay_secs, .. }) = &c.recipe.price {
        prices(index, m, cfg, start, until, *delay_secs).await?;
    }
    Ok(Batch {
        start,
        bars,
        marks,
        funding,
    })
}
fn compact<const N: usize>(rows: &mut Vec<[f64; N]>, cut: i64) {
    let left = rows.partition_point(|r| r[0] < cut as f64);
    rows.drain(..left);
}
pub(super) fn retain(m: &mut Market, now: i64) {
    compact(&mut m.five, now - 18000);
    for data in [&mut m.main, &mut m.peer, &mut m.spot, &mut m.other] {
        compact(data, now - 18000);
    }
    for data in [&mut m.asset, &mut m.minute, &mut m.quoted, &mut m.relative] {
        compact(data, now - 174000);
    }
}

pub(super) async fn prior(index: &Index, until: i64, step: i64, lookback: i64) -> Result<Vec<Bar>> {
    let spec = index.refresh.as_ref().context("数据源没有增量配置")?;
    let inst = contract(&index.symbol, &index.venue, spec.trade_volume)?;
    let n = (lookback + step - 1) / step + 1;
    ensure!(n * step <= 94000, "回踩观察期超出实时采样可覆盖的范围");
    range(&inst, index.interval, until - n * step, until).await
}

/// Only retry reads, never a transition of the learning cursor or an order.
/// Lookback buffers are append-only and each range begins after its own
/// watermark, so a late reference candle cannot duplicate earlier input.
pub(super) async fn settled(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    start: i64,
    end: i64,
) -> Result<Batch> {
    use tokio::time::{Duration, Instant, sleep, timeout_at};
    let mut last = None;
    let deadline = Instant::now() + Duration::from_millis(7800);
    for delay in [0, 250, 650, 1000, 1450, 1900] {
        if Instant::now() + Duration::from_millis(delay) >= deadline {
            break;
        }
        if delay != 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        let limit = deadline.min(Instant::now() + Duration::from_millis(3200));
        match timeout_at(limit, gather(index, c, m, start, end)).await {
            Ok(Ok(batch)) => return Ok(batch),
            Ok(Err(err))
                if err.is::<crate::market::collector::Throttled>()
                    || (err.is::<reqwest::Error>() && !quotes::temporary(&err)) =>
            {
                return Err(err);
            }
            Ok(Err(err)) => last = Some(err),
            Err(_) => last = Some(anyhow::anyhow!("收盘数据补读超时")),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("本次收盘数据补读已超时")))
        .context("无法取得完整收盘数据")
}

#[cfg(test)]
mod tests {
    use super::{FundingWindow::*, funding_window};
    use serde_json::json;
    #[test]
    fn funding_boundary_is_required_before_and_after_the_schedule_rolls() {
        let cfg = |t| json!({"funding_next_apply":t,"funding_interval":3600});
        for next in [7200, 10800] {
            assert_eq!(funding_window(&cfg(next), 7190, 7200).unwrap(), Due(7200));
        }
        assert_eq!(funding_window(&cfg(10800), 7200, 7210).unwrap(), Between);
        assert_eq!(funding_window(&cfg(10800), 3600, 3610).unwrap(), History);
        assert!(funding_window(&json!({}), 7190, 7200).is_err());
    }
}
