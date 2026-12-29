use super::{Api, interval};
use crate::{
    domain::{Bar, Instrument},
    storage::Store,
    workbench::{quotes, tape::Source},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
pub(super) fn source(db: &Store, a: &Access, h: &HeaderMap) -> Result<Source> {
    Source::open(
        db,
        a,
        h.get("x-quant-tape")
            .map(|s| s.to_str())
            .transpose()?
            .unwrap_or("public"),
    )
}

#[derive(Deserialize, Default)]
pub(super) struct Request {
    symbol: Option<String>,
    exchange: Option<String>,
    interval: Option<String>,
    before: Option<i64>,
    after: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    step: Option<u32>,
    ts: Option<i64>,
}
impl Request {
    fn symbol<'a>(&'a self, tape: &'a Source) -> &'a str {
        self.symbol.as_deref().unwrap_or_else(|| match tape {
            Source::File { archive, .. } => &archive.instrument.symbol,
            _ => "ETH_USDT",
        })
    }
    async fn instrument(&self, tape: &Source) -> Result<Instrument> {
        let venue = tape.venue(self.exchange.as_deref())?;
        tape.instrument(&venue, self.symbol(tape)).await
    }
}

fn chart(bars: &[Bar], step: u32) -> Vec<Value> {
    bars.iter().map(|b|json!({"ts":b.ts-i64::from(step),"open":b.open,"high":b.high,"low":b.low,"close":b.close,"volume":b.volume})).collect()
}
const COMMON: [&str; 3] = ["ETH_USDT", "BTC_USDT", "SOL_USDT"];
pub(super) async fn symbols(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<Json<Value>> {
    let tape = source(&db, &a, &h)?;
    let venue = tape.venue(q.exchange.as_deref())?;
    let (symbols, fallback) = match &tape {
        Source::Public => match quotes::prices(&venue).await {
            Ok(prices) => (prices.into_keys().collect(), false),
            Err(_) => (COMMON.map(String::from).to_vec(), true),
        },
        Source::File { archive, .. } => (vec![archive.instrument.symbol.clone()], false),
        Source::Sample => (COMMON.map(String::from).to_vec(), false),
    };
    Ok(Json(
        json!({"symbols":symbols,"exchange":venue,"network":tape.network(),"fallback":fallback}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LimitQuery {
    exchange: crate::exchange::venue::Venue,
    symbol: String,
}
pub(super) async fn leverage(Query(query): Query<LimitQuery>) -> Api<Json<Value>> {
    let limits = crate::workbench::contracts::limits::read(query.exchange, &query.symbol).await?;
    Ok(Json(
        json!({"exchange":query.exchange,"symbol":query.symbol,"limits":limits}),
    ))
}

pub(super) async fn candles(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<Json<Value>> {
    let unit = q.interval.as_deref().unwrap_or("5m");
    let base = interval(unit)?;
    let step = q.step.unwrap_or(base);
    let archive = h
        .get("x-quant-tape")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("public");
    let root = crate::workbench::calibrated::root(&db, &a.workspace);
    let private = archive.len() == 64
        && archive.bytes().all(|b| b.is_ascii_hexdigit())
        && root.join(archive).is_dir();
    let (tape, window, range) = if private {
        let id = archive.to_owned();
        let feed = tokio::task::spawn_blocking(move || {
            crate::backtest::calibrated::Chart::open(&root.join(&id), &id)
        })
        .await
        .map_err(anyhow::Error::from)??;
        let range = (feed.start, feed.until);
        (None, Some(feed), range)
    } else {
        let tape = source(&db, &a, &h)?;
        let range = tape.range(now());
        (Some(tape), None, range)
    };
    let w = i64::from(base);
    let last = range.1 / w * w;
    let first = (range.0 + w - 1) / w * w;
    let page = if base == 10 { 1800 } else { 360 };
    let before = q.before.unwrap_or(last);
    let end = q.end.unwrap_or_else(|| before.min(last));
    let start = q.start.unwrap_or_else(|| {
        (end.saturating_sub(page * w))
            .max(q.after.unwrap_or(first))
            .max(first)
            .min(end)
            .div_euclid(w)
            * w
    });
    if end.saturating_sub(start) / i64::from(step.max(1)) > 5000
        || start < 0
        || end < start
        || end > 253402300799
        || start % w != 0
        || end % w != 0
        || !(base..=1_209_600).contains(&step)
    {
        return Err(anyhow::anyhow!("行情范围须按周期对齐").into());
    }
    let (symbol, exchange, network, key, rows) = if let Some(mut feed) = window {
        if q.symbol.as_ref().is_some_and(|s| *s != feed.symbol)
            || q.exchange.as_ref().is_some_and(|v| *v != feed.venue)
        {
            return Err(anyhow::anyhow!("图表合约与校准归档不匹配").into());
        }
        let symbol = feed.symbol.clone();
        let venue = feed.venue.clone();
        let rows = tokio::task::spawn_blocking(move || feed.window(start, end, step))
            .await
            .map_err(anyhow::Error::from)??;
        (symbol, venue, "archive", archive.to_owned(), rows)
    } else {
        let tape = tape.context("缺少行情来源")?;
        let symbol = q.symbol(&tape);
        let venue = tape.venue(q.exchange.as_deref())?;
        let to = end.min(last).max(start);
        if matches!(tape, Source::Public)
            && venue == "binance"
            && step.is_multiple_of(base)
            && let Some(rows) =
                crate::workbench::binance_daily::chart(&db, &a, symbol, step, start, to).await?
        {
            (
                symbol.to_owned(),
                venue,
                "archive",
                "binance-daily".to_owned(),
                rows,
            )
        } else {
            let inst = tape.chart_instrument(&venue, symbol).await?;
            let rows = tape.bars(&inst, base, step, start, to).await?;
            (
                inst.symbol,
                inst.exchange,
                tape.network(),
                tape.key().to_owned(),
                rows,
            )
        }
    };
    let has_more =
        start > first && q.after.is_none_or(|after| start > after) && (private || !rows.is_empty());
    Ok(Json(
        json!({"symbol":symbol,"interval":unit,"network":network,"source":key,"exchange":exchange,
        "start":start,"end":end,"step":step,"forming":false,"stale":false,"as_of":range.1,
        "has_more":has_more,"bars":chart(&rows,step)}),
    ))
}

// Only native public data or the explicitly selected offline sample can
// stream. Private tapes stay immutable even when a user navigates back.
pub(super) async fn live(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<axum::response::Response> {
    use axum::response::{
        IntoResponse, Sse,
        sse::{Event, KeepAlive},
    };
    use futures_util::{StreamExt, stream};
    let tape = source(&db, &a, &h)?;
    if matches!(tape, Source::File { .. }) {
        return Err(anyhow::anyhow!("已冻结的归档不提供实时行情").into());
    }
    let unit = q.interval.as_deref().unwrap_or("5m").to_owned();
    let step = interval(&unit)?;
    let venue = tape.venue(q.exchange.as_deref())?;
    let inst = tape.chart_instrument(&venue, q.symbol(&tape)).await?;
    let rx = crate::workbench::live::subscribe(inst.clone(), step, matches!(tape, Source::Sample))?;
    let base = json!({"symbol":inst.symbol,"exchange":inst.exchange,"source":tape.key(),"interval":unit,"step":step});
    let events = stream::unfold((rx, true, base), move |(mut rx, first, base)| async move {
        let tick = loop {
            if !first || rx.borrow().is_none() {
                rx.changed().await.ok()?;
            }
            if let Some(t) = *rx.borrow_and_update() {
                break t;
            }
        };
        let mut data = base.clone();
        let bar = tick.bar;
        data["as_of"] = json!(tick.at);
        data["mode"] = json!(tick.mode);
        data["forming"] = json!(true);
        data["bar"] = json!({"ts":bar.ts-i64::from(step),"open":bar.open,"high":bar.high,
          "low":bar.low,"close":bar.close,"volume":bar.volume});
        let event = Event::default().data(data.to_string());
        Some((Ok::<_, std::convert::Infallible>(event), (rx, false, base)))
    });
    // Reconnect periodically to check the session and workspace again.
    let stop = async {
        tokio::select! {_=tokio::time::sleep(std::time::Duration::from_secs(300))=>(),_=tokio::signal::ctrl_c()=>()}
    };
    let mut response = Sse::new(events.take_until(stop))
        .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(5)))
        .into_response();
    response.headers_mut().insert(
        "x-accel-buffering",
        axum::http::HeaderValue::from_static("no"),
    );
    Ok(response)
}

pub(super) async fn prices(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<Json<Value>> {
    let tape = source(&db, &a, &h)?;
    let venue = tape.venue(q.exchange.as_deref())?;
    let mut prices = json!({});
    match &tape {
        Source::File { archive, root } => {
            let root = root.clone();
            let id = archive.id.clone();
            let bars = tokio::task::spawn_blocking(move || {
                crate::market::archive::window(&root, &id, None, 1)
            })
            .await
            .map_err(anyhow::Error::from)??;
            prices[&archive.instrument.symbol] = json!(bars.last().map(|b| b.close));
        }
        Source::Public => {
            prices = json!(quotes::prices(&venue).await?);
        }
        Source::Sample => {
            for sym in COMMON {
                let end = now() / 10 * 10;
                prices[sym] = json!(
                    crate::workbench::tape::sample(sym, end - 10, end, 10)
                        .next()
                        .map(|r| r.close)
                );
            }
        }
    }
    Ok(Json(
        json!({"network":tape.network(),"exchange":venue,"prices":prices,"stale":false}),
    ))
}

pub(super) async fn prints(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<axum::response::Response> {
    use axum::response::IntoResponse;
    let tape = source(&db, &a, &h)?;
    let ts = q.ts.context("缺少逐笔时间")?;
    let venue = tape.venue(q.exchange.as_deref())?;
    let symbol = q.symbol(&tape);
    if matches!(tape, Source::Public)
        && venue == "gate"
        && crate::exchange::public::history::gate::archive_only(ts.saturating_sub(120), now())
        && h.get("accept")
            .and_then(|s| s.to_str().ok())
            .is_some_and(|s| s.split(',').any(|v| v.trim() == "application/x-ndjson"))
    {
        crate::exchange::public::history::Window::new(
            crate::exchange::venue::Venue::Gate,
            symbol,
            ts,
            120,
        )?;
        return Ok(archived_prints(db, a, symbol.to_owned(), ts));
    }
    let data = if matches!(tape, Source::Public) {
        tokio::time::timeout(
            std::time::Duration::from_secs(18),
            quotes::prints(&venue, symbol, ts),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| {
            json!({
                "symbol":symbol,"exchange":venue,"ts":ts,"rows":[],"complete":false,
                "message":"该平台未能提供这段时间的公开成交，请检查行情保留范围或稍后重试。"
            })
        })
    } else {
        json!({"symbol":symbol,"exchange":venue,"ts":ts,"rows":[],"complete":false,"message":"该行情源只有 K 线，未记录交易所逐笔成交。"})
    };
    Ok(Json(data).into_response())
}

// Only the inspector opts into a long read. An ordinary JSON request
// stays bounded. Disconnecting drops the transfer future and the next
// request can resume the verified byte prefix.
fn archived_prints(db: Store, access: Access, symbol: String, ts: i64) -> axum::response::Response {
    use axum::{body::Body, response::IntoResponse};
    let (progress, updates) = tokio::sync::watch::channel(json!({"pending":true}));
    let work = Box::pin(async move {
        let result =
            quotes::archived_prints(&db, &access, &symbol, ts, |month, received, total| {
                progress.send_replace(
                    json!({"pending":true,"month":month,"received":received,"total":total}),
                );
            })
            .await;
        result.unwrap_or_else(|_| {
            json!({"exchange":"gate","archived":true,"symbol":symbol,"ts":ts,
            "rows":[],"complete":false,"message":"Gate 官方成交月档暂时无法完整核验，请稍后重试。"})
        })
    });
    let stream = futures_util::stream::unfold(
        (Some(work), updates),
        |(work, updates)| async move {
            let mut work = work?;
            let (line, next) = tokio::select! {
                result=&mut work=>(result,None),
                _=tokio::time::sleep(std::time::Duration::from_secs(1))=>(updates.borrow().clone(),Some(work)),
            };
            Some((
                Ok::<_, std::convert::Infallible>(format!("{line}\n")),
                (next, updates),
            ))
        },
    );
    (
        [
            ("content-type", "application/x-ndjson"),
            ("x-accel-buffering", "no"),
            ("cache-control", "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn market(tape: &Source, q: &Request) -> Result<Value> {
    let inst = q.instrument(tape).await?;
    let (lo, now) = tape.range(now());
    let step = match tape {
        Source::File { archive, .. } if !300u32.is_multiple_of(archive.interval_secs) => {
            archive.interval_secs
        }
        _ => 300,
    };
    let w = i64::from(step);
    let end = now / w * w;
    let start = (end - 288 * w).max((lo + w - 1) / w * w).min(end);
    let bars = tape.bars(&inst, step, step, start, end).await?;
    let last = bars.last().context("当前数据源暂无完整 K 线")?;
    let quote = if matches!(tape, Source::Public) && inst.exchange == "gate" {
        quotes::quote(&quotes::gate_contract(&inst.symbol).await?, now)
    } else {
        json!({"ts":last.ts,"mark_price":last.mark,"last":last.close,"tick_size":inst.tick_size,"lot_size":inst.units()})
    };
    let day: Vec<_> = bars.iter().filter(|r| r.ts > end - 86400).collect();
    ensure!(!day.is_empty(), "缺少最近行情");
    let hi = day.iter().map(|b| b.high).reduce(f64::max);
    let low = day.iter().map(|b| b.low).reduce(f64::min);
    let prev = day
        .first()
        .filter(|b| b.ts - w <= end - 86400)
        .map(|b| b.open);
    let change = prev.map(|open| (last.close / open - 1.) * 100.);
    let mut atr = None;
    if bars.len() >= 15 {
        let tr = bars
            .windows(2)
            .map(|r| r[1].high.max(r[0].close) - r[1].low.min(r[0].close));
        let mut value = tr.clone().take(14).sum::<f64>() / 14.;
        for n in tr.skip(14) {
            value += (n - value) / 14.;
        }
        atr = Some(value);
    }
    Ok(
        json!({"symbol":inst.symbol,"exchange":inst.exchange,"network":tape.network(),"quote":quote,"instrument":inst,"stale":false,
        "high_24h":hi,"low_24h":low,"change_24h_pct":change,"close_price":last.close,"atr_usdt":atr,"interval_secs":step,
        "candles":chart(&bars,step)}),
    )
}

pub(super) async fn overview(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> Api<Json<Value>> {
    let tape = source(&db, &a, &h)?;
    let market = market(&tape, &q).await?;
    let jobs = super::research::recent(&db, &a, 0).await?;
    let at = now();
    let events = crate::workbench::news::feed(&db, at, false).await?;
    Ok(Json(
        json!({"now":at,"source":tape.key(),"market":market,"research_jobs":jobs,"events":events}),
    ))
}

pub(super) async fn feed(
    State(db): State<Store>,
    Extension(_): Extension<Access>,
) -> Api<Json<Value>> {
    Ok(Json(crate::workbench::news::feed(&db, now(), true).await?))
}
pub(super) async fn refresh(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Api<Json<Value>> {
    if !a.can_write() {
        return Err(anyhow::anyhow!("工作区只读").into());
    }
    crate::workbench::news::refresh(&db).await?;
    Ok(Json(crate::workbench::news::feed(&db, now(), true).await?))
}
pub(super) async fn study(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(q): Json<crate::workbench::study::Study>,
) -> Api<Json<Value>> {
    Ok(Json(q.run(source(&db, &a, &h)?, now()).await?))
}
