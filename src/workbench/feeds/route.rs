//! Exact, complete pages only. A standby cannot broaden the venue set,
//! replace part of a candle, or turn a missing contributor into zero.
use super::{
    Kind, Mode, Provider, Selected, current, observe,
    public::{self, Window},
};
use crate::{
    domain::Bar,
    exchange::{public::Feed, venue::Venue},
    market::OpenInterest,
    workbench::{
        contracts,
        interest::{STEP, venues},
        replay::check_range,
    },
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::sync::Arc;

fn safe_json(body: &[u8]) -> Result<Value> {
    serde_json::from_slice(body).map_err(|_| anyhow::anyhow!("预期 JSON，收到无效内容"))
}

pub(super) async fn chain<T, N, F>(
    venue: Venue,
    symbol: &str,
    channel: Kind,
    native: N,
    custom: impl Fn(Arc<Selected>, Provider) -> F,
    complete: impl Fn(&T) -> bool,
) -> Result<T>
where
    N: Future<Output = Result<T>>,
    F: Future<Output = Result<T>>,
{
    let Some(plan) = current() else {
        return native.await;
    };
    let matched =
        |p: &&Provider| p.venue == venue && p.kind.channel() == channel && p.matches(symbol);
    let providers: Vec<_> = plan.providers.iter().filter(matched).collect();
    if providers.is_empty() {
        return native.await;
    }
    let mut errors = Vec::new();
    let mut original = None;
    let mut native = Some(native);
    for source in providers
        .iter()
        .copied()
        .filter(|p| p.mode == Mode::Preferred)
        .map(Some)
        .chain(std::iter::once(None))
        .chain(
            providers
                .iter()
                .copied()
                .filter(|p| p.mode == Mode::Fallback)
                .map(Some),
        )
    {
        let Some(p) = source else {
            let result = native.take().context("重复请求原生接口")?.await;
            if let Ok(value) = &result
                && complete(value)
            {
                return result;
            }
            original = Some(result);
            continue;
        };
        // A native response may be intentionally sparse or still waiting
        // for publication. Never replace its exact points with estimates.
        if p.kind == Kind::Snapshot && original.as_ref().is_some_and(Result::is_ok) {
            continue;
        }
        let result = Box::pin(custom(plan.clone(), p.clone())).await;
        let err = match result {
            Ok(value) if complete(&value) => {
                if let Some(index) = plan.providers.iter().position(|v| v == p)
                    && let Ok(mut used) = plan.used.lock()
                {
                    used.insert(index);
                }
                observe::health(&plan.db, p, true, &format!("{symbol} 已采用")).await;
                return Ok(value);
            }
            Ok(_) => "未覆盖完整区间".to_owned(),
            Err(e) => format!("{}", e).chars().take(160).collect(),
        };
        observe::health(&plan.db, p, false, &err).await;
        errors.push(format!("{} · {err}", p.name));
    }
    // Preserve native grace periods, sparse historical observations and
    // typed errors (e.g. Unpublished) after exhausting the other sources.
    original.context("缺少原生行情接口")?.with_context(|| {
        format!(
            "{} {symbol} 自定义来源均不可用（{}），原生接口也失败",
            venue.id(),
            errors.join("，")
        )
    })
}

pub(super) async fn read_contract(p: &Provider, symbol: &str) -> Result<Value> {
    let w = Window {
        symbol,
        period: "",
        step: 1,
        start: 0,
        end: 0,
        limit: 1,
    };
    let body = public::read(p, &w).await?;
    let data = safe_json(&body)?;
    contracts::decode(p.venue, symbol, &data)?;
    Ok(data)
}

pub(in crate::workbench) async fn contract(
    venue: Venue,
    symbol: &str,
    native: impl Future<Output = Result<Value>>,
) -> Result<Value> {
    if current().is_some_and(|p| p.connected) {
        return native.await;
    }
    chain(
        venue,
        symbol,
        Kind::Contracts,
        native,
        |_, p| async move { read_contract(&p, symbol).await },
        |data| contracts::decode(venue, symbol, data).is_ok(),
    )
    .await
}

pub(super) async fn read_bars(p: &Provider, feed: &Feed, w: &Window<'_>) -> Result<Vec<Bar>> {
    let raw = public::read(p, w).await?;
    let bars = if let Some(c) = &p.columns {
        c.candles(p, w, &safe_json(&raw)?)?
    } else {
        feed.decode(&raw, w.start, w.end)
            .map_err(|_| anyhow::anyhow!("K 线响应不符合所选交易所格式"))?
    };
    check_range(&bars, w.step, w.start, w.end)?;
    Ok(bars)
}

pub(in crate::workbench) async fn candles(
    feed: &Feed,
    inst: &crate::domain::Instrument,
    step: u32,
    start: i64,
    end: i64,
    native: impl Future<Output = Result<Vec<Bar>>>,
) -> Result<Vec<Bar>> {
    let symbol = &inst.symbol;
    let venue = inst.exchange.parse()?;
    chain(
        venue,
        symbol,
        Kind::Candles,
        native,
        |plan, p| async move {
            if p.kind == Kind::Stream {
                return observe::bars(&plan.db, &p, symbol, step, start, end).await;
            }
            let mut out = vec![];
            let mut cursor = start;
            while cursor < end {
                let until = (cursor + 500 * i64::from(step)).min(end);
                let w = Window {
                    symbol,
                    step,
                    period: feed.period(),
                    start: cursor,
                    end: until,
                    limit: (until - cursor) / i64::from(step),
                };
                out.extend(read_bars(&p, feed, &w).await?);
                cursor = until;
            }
            Ok(out)
        },
        |bars| check_range(bars, step, start, end).is_ok(),
    )
    .await
}

pub(super) async fn read_interest(
    p: &Provider,
    symbol: &str,
    lo: i64,
    hi: i64,
) -> Result<Vec<OpenInterest>> {
    let contract = p.venue.contract(symbol)?;
    let mut start = lo;
    let mut out = vec![];
    while start <= hi {
        let end = hi.min(start + 499 * STEP);
        let w = Window {
            symbol,
            period: "5m",
            step: 300,
            start,
            end,
            limit: (end - start) / STEP + 1,
        };
        let raw = public::read(p, &w).await?;
        let json = safe_json(&raw)?;
        let rows = if let Some(c) = &p.columns {
            c.interest(p, &w, &json)?
        } else {
            venues::binance_rows(&json, &contract, start, end)?
        };
        ensure!(
            full_interest(&rows, start, end),
            "未覆盖完整的 5 分钟持仓量区间"
        );
        out.extend(rows);
        start = end + STEP;
    }
    OpenInterest::validate(&out)?;
    Ok(out)
}

fn full_interest(rows: &[OpenInterest], lo: i64, hi: i64) -> bool {
    rows.len() as i64 == (hi - lo) / STEP + 1
        && rows
            .iter()
            .enumerate()
            .all(|(i, r)| r.ts == lo + i as i64 * STEP)
        && OpenInterest::validate(rows).is_ok()
}

pub(in crate::workbench) async fn interest(
    venue: Venue,
    symbol: &str,
    lo: i64,
    hi: i64,
    native: impl Future<Output = Result<Vec<OpenInterest>>>,
) -> Result<Vec<OpenInterest>> {
    chain(
        venue,
        symbol,
        Kind::Interest,
        native,
        |plan, p| async move {
            if p.kind == Kind::Snapshot {
                return observe::interest(&plan.db, &p, symbol, lo, hi).await;
            }
            read_interest(&p, symbol, lo, hi).await
        },
        |rows| full_interest(rows, lo, hi),
    )
    .await
}

pub(super) async fn read_snapshot(p: &Provider, symbol: &str) -> Result<Value> {
    let w = Window {
        symbol,
        period: "5m",
        step: 300,
        start: 0,
        end: 0,
        limit: 1,
    };
    safe_json(&public::read(p, &w).await?)
}
