//! Access only existing workbench data sources. Dates are UTC, with the
//! same exclusive-close timestamps as execution records.
use super::Context;
use crate::{
    market::archive,
    workbench::{replay::parse, tape::Source},
};
use anyhow::{Result, ensure};
use chrono::Utc;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Archives {
    symbol: Option<String>,
    #[serde(default)]
    offset: usize,
}
pub(super) async fn archives(ctx: &Context<'_>, q: Archives) -> Result<Value> {
    let mut tapes = crate::workbench::calibration::library(ctx.db, &ctx.access().workspace);
    if let Some(rows) = tapes.as_array_mut() {
        rows.retain(|r| q.symbol.as_ref().is_none_or(|s| r["symbol"] == *s));
    }
    let shared = ctx.db.public_archives();
    let private = ctx.db.workspace(&ctx.access().workspace).join("inputs");
    tokio::task::spawn_blocking(move||{
        let mut items=Vec::new();
        for (scope,root) in [("private",private),("shared",shared)]{
            for row in archive::list(&root)?{
                if q.symbol.as_ref().is_some_and(|s|s!=&row.instrument.symbol){continue;}
                items.push(json!({"id":row.id,"scope":scope,"exchange":row.instrument.exchange,
                    "symbol":row.instrument.symbol,"sample_seconds":row.interval_secs,
                    "start_ts":row.from-i64::from(row.interval_secs),"end_ts":row.to,
                    "bars":row.rows,"replacement_segments":row.replacements.len()}))
            }
        }
        Ok(json!({"trade_archives":tapes,"total":items.len(),"offset":q.offset,"archives":items.into_iter().skip(q.offset).take(30).collect::<Vec<_>>()}))
    }).await?
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Candles {
    /// public、sample 或 market_archives 返回的归档 ID。
    source: String,
    exchange: Option<String>,
    /// 例如 ETH_USDT。
    symbol: String,
    /// 单根 K 线秒数。默认 300 秒，最长 1 天。
    seconds: Option<u32>,
    /// 取截止时间前的 K 线，默认 50 根，最多 300 根。
    count: Option<u32>,
    /// UTC 截止时间，可用 YYYY-MM-DDTHH:MM，默认最近一次收盘。
    end: Option<String>,
}

pub(super) async fn candles(ctx: &Context<'_>, q: Candles) -> Result<Value> {
    let routes = crate::workbench::feeds::Plan::chart(ctx.db).await?;
    routes.scope(candles_scoped(ctx, q)).await
}

async fn candles_scoped(ctx: &Context<'_>, q: Candles) -> Result<Value> {
    let tape = Source::open(ctx.db, ctx.access(), &q.source)?;
    let exchange = tape.venue(q.exchange.as_deref())?;
    let count = q.count.unwrap_or(50);
    ensure!((1..=300).contains(&count), "一次读取 1 至 300 根 K 线");
    let step = q.seconds.unwrap_or(300);
    ensure!(
        matches!(step, 10 | 60 | 300 | 900 | 1800 | 3600 | 14400 | 86400),
        "请选 10 秒、1/5/15/30 分钟、1/4 小时或 1 日"
    );
    ensure!(
        !matches!(tape, Source::Public) || step >= 60 || exchange == "gate",
        "该交易所最小周期为 1 分钟"
    );
    let width = i64::from(step);
    let now = Utc::now().timestamp();
    let (first, last) = tape.range(now);
    let latest = last.min(now) / width * width;
    let end = q.end.as_deref().map(parse).transpose()?.unwrap_or(latest);
    ensure!(
        end > first && end <= latest && end % width == 0,
        "截止时间需为行情范围内已对齐的收盘时间"
    );
    let start = (end - i64::from(count) * width).max((first + width - 1) / width * width);
    ensure!(start < end, "此时段没有已收盘的 K 线");
    let (rows, source) = if matches!(tape, Source::Public)
        && exchange == "binance"
        && let Some(rows) = crate::workbench::binance_daily::chart(
            ctx.db,
            ctx.access(),
            &q.symbol,
            step,
            start,
            end,
        )
        .await?
    {
        (rows, "binance-daily")
    } else {
        let instrument = tape.chart_instrument(&exchange, &q.symbol).await?;
        (
            tape.bars(&instrument, step, step, start, end).await?,
            q.source.as_str(),
        )
    };
    let bars: Vec<_> = rows
        .iter()
        .map(|b| json!([b.ts, b.open, b.high, b.low, b.close, b.volume]))
        .collect();
    let expected = (end - start) / width;
    Ok(
        json!({"exchange":exchange,"symbol":q.symbol,"seconds":step,"source":source,
        "start_ts":start,"end_ts":end,"requested":count,"returned":bars.len(),
        "complete":expected==i64::from(count) && rows.len() as i64==expected &&
            rows.iter().enumerate().all(|(i,b)|b.ts==start+(i as i64+1)*width),
        "columns":["close_ts","open","high","low","close","volume"],"bars":bars}),
    )
}
