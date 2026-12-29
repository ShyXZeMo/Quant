//! Optional server-side collection. Store only real closed 1m candles and
//! opt-in, pre-boundary OI observations. No browser, keys or external relay.
mod stream;

use super::{Config, Kind, Mode, Provider, route};
use crate::{
    domain::Bar,
    market::OpenInterest,
    storage::Store,
    workbench::{
        interest::STEP,
        replay::{check_range, readable},
        tape,
    },
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::types::Json;
use std::time::Duration;
pub(super) use stream::probe;
use tokio::{task::JoinSet, time};

const RETAIN: i64 = 7 * 86400;

pub(super) async fn status(db: &Store, p: &Provider) -> Result<Value> {
    let id = p.id()?;
    let status: Option<(i64, bool, String)> =
        sqlx::query_as("SELECT checked,ok,message FROM feed_health WHERE provider=?")
            .bind(&id)
            .fetch_optional(&db.market)
            .await?;
    let mut observations = vec![];
    if p.kind.collected() {
        for symbol in &p.symbols {
            let (count,first,last):(i64,Option<i64>,Option<i64>)=sqlx::query_as(
                "SELECT count(*),min(ts),max(ts) FROM feed_observations WHERE provider=? AND symbol=? AND ts<=unixepoch()")
                .bind(&id).bind(symbol).fetch_one(&db.market).await?;
            observations.push(json!({"symbol":symbol,"count":count,"first":first,"last":last}));
        }
    }
    Ok(
        json!({"last":status.map(|(checked,ok,message)|json!({"checked":checked,"ok":ok,"message":message})),
        "observations":observations}),
    )
}

// Recording diagnostics is best-effort. Disk contention must not delay
// delivery of a validated close to a running task.
pub(super) async fn health(db: &Store, p: &Provider, ok: bool, message: &str) {
    let Ok(id) = p.id() else { return };
    let _=time::timeout(Duration::from_millis(75),sqlx::query(
        "INSERT INTO feed_health(provider,checked,ok,message) VALUES(?,unixepoch(),?,?)
         ON CONFLICT(provider) DO UPDATE SET checked=excluded.checked,ok=excluded.ok,message=excluded.message
         WHERE feed_health.checked<unixepoch()-10 OR feed_health.ok<>excluded.ok")
        .bind(id).bind(ok).bind(message.chars().take(160).collect::<String>()).execute(&db.market)).await;
}

pub(crate) async fn serve(db: Store) {
    let mut tasks = JoinSet::new();
    let mut last = Vec::new();
    let mut cleanup = 0;
    loop {
        let now = Utc::now().timestamp();
        if now >= cleanup {
            let _ = sqlx::query("DELETE FROM feed_observations WHERE ts<?")
                .bind(now - RETAIN)
                .execute(&db.market)
                .await;
            let _ = sqlx::query("DELETE FROM feed_health WHERE checked<?")
                .bind(now - RETAIN)
                .execute(&db.market)
                .await;
            cleanup = now + 3600;
        }
        if let Ok((_, cfg)) = Config::load(&db).await {
            let observing: Vec<_> = cfg
                .providers
                .into_iter()
                .filter(|p| p.kind.collected() && p.mode != Mode::Disabled)
                .collect();
            if observing != last || tasks.try_join_next().is_some() {
                tasks.shutdown().await;
                for p in &observing {
                    if p.kind == Kind::Stream {
                        for s in &p.symbols {
                            tasks.spawn(stream::listen(db.clone(), p.clone(), s.clone()));
                        }
                    } else {
                        tasks.spawn(poll(db.clone(), p.clone()));
                    }
                }
                last = observing;
            }
        }
        time::sleep(Duration::from_secs(10)).await;
    }
}

async fn wait_until(ms: i64) {
    let delay = ms - Utc::now().timestamp_millis();
    if delay > 0 {
        time::sleep(Duration::from_millis(delay as u64)).await;
    }
}

async fn poll(db: Store, p: Provider) {
    loop {
        let now = Utc::now().timestamp_millis();
        let boundary = (now.div_euclid(STEP * 1000) + 1) * STEP * 1000;
        // Fixed targets avoid drifting across a close when the service is
        // slow. A late or older last reading cannot evict an earlier one.
        let mut saved = false;
        for lead in [75, 45, 15, 5] {
            let at = boundary - lead * 1000;
            if Utc::now().timestamp_millis() > at {
                continue;
            }
            wait_until(at).await;
            let remaining = boundary - Utc::now().timestamp_millis();
            if remaining <= 0 {
                break;
            }
            let update = time::timeout(Duration::from_millis(remaining as u64), sample(&db, &p))
                .await
                .context("截止收盘仍未收到响应")
                .and_then(|r| r);
            match update {
                Ok(()) => {
                    saved = true;
                    health(&db, &p, true, "已记录收盘前观测，收盘后可用").await;
                }
                Err(e) if saved => {
                    health(
                        &db,
                        &p,
                        true,
                        &format!("已保留本轮较早观测，最新请求失败 · {e}"),
                    )
                    .await
                }
                Err(e) => health(&db, &p, false, &e.to_string()).await,
            }
        }
        wait_until(boundary).await;
    }
}

async fn sample(db: &Store, p: &Provider) -> Result<()> {
    let columns = p.columns.as_ref().context("缺少观测映射")?;
    let shared = !["{symbol}", "{contract}", "{base}"]
        .iter()
        .any(|s| p.url.contains(s));
    let mut cached = None;
    let mut error = None;
    for symbol in &p.symbols {
        if cached.is_none() || !shared {
            let data = route::read_snapshot(p, symbol).await?;
            cached = Some((data, Utc::now().timestamp_millis()));
        }
        let (data, received) = cached.as_ref().context("缺少观测")?;
        let result = async {
            let (observed, value) = columns.snapshot(p, symbol, data, *received)?;
            put_snapshot(db, p, symbol, observed, *received, value).await
        }
        .await;
        if let Err(e) = result {
            error = Some(anyhow::anyhow!("{symbol} · {e}"))
        }
    }
    error.map_or(Ok(()), Err)
}

pub(super) async fn put_snapshot(
    db: &Store,
    p: &Provider,
    symbol: &str,
    observed: i64,
    received: i64,
    value: f64,
) -> Result<()> {
    let ts = (received.div_euclid(1000 * STEP) + 1) * STEP;
    ensure!(
        observed <= received
            && observed >= ts * 1000 - 120_000
            && value.is_finite()
            && value > 0.
            && value <= 1e20,
        "快照距收盘超过 120 秒或数量无效"
    );
    // Both provider publication and receipt must precede the boundary.
    // Never insert a point for an already closed interval.
    sqlx::query(
        "INSERT INTO feed_observations(provider,symbol,step,ts,observed_ms,received_ms,payload)
        VALUES(?,?,300,?,?,?,?) ON CONFLICT(provider,symbol,step,ts) DO UPDATE SET
        observed_ms=excluded.observed_ms,received_ms=excluded.received_ms,payload=excluded.payload
        WHERE excluded.observed_ms>feed_observations.observed_ms",
    )
    .bind(p.id()?)
    .bind(symbol)
    .bind(ts)
    .bind(observed)
    .bind(received)
    .bind(Json(value))
    .execute(&db.market)
    .await
    .context("保存公开快照失败")?;
    Ok(())
}

pub(super) struct Sample {
    pub ts: i64,
    pub value: f64,
    pub observed_ms: i64,
}

pub(super) async fn samples(
    db: &Store,
    p: &Provider,
    symbol: &str,
    lo: i64,
    hi: i64,
) -> Result<Vec<Sample>> {
    ensure!(
        hi <= Utc::now().timestamp() && hi - lo <= RETAIN,
        "采样仅提供最近 7 天的已结束区间"
    );
    let rows:Vec<(i64,i64,i64,Json<f64>)>=sqlx::query_as("SELECT ts,observed_ms,received_ms,payload
        FROM feed_observations WHERE provider=? AND symbol=? AND step=300 AND ts BETWEEN ? AND ? ORDER BY ts")
        .bind(p.id()?).bind(symbol).bind(lo).bind(hi).fetch_all(&db.market).await?;
    let mut out = vec![];
    let mut next = lo;
    for (ts, observed, received, Json(value)) in rows {
        ensure!(
            ts == next
                && observed >= ts * 1000 - 120_000
                && observed <= received
                && received < ts * 1000
                && value.is_finite()
                && value > 0.
                && value <= 1e20,
            "缺少 {} 的有效采样，不能回填",
            readable(next)
        );
        out.push(Sample {
            ts,
            value,
            observed_ms: observed,
        });
        next += STEP;
    }
    ensure!(next > hi, "尚未采到 {}，请等待积累足够历史", readable(next));
    Ok(out)
}

pub(super) async fn interest(
    db: &Store,
    p: &Provider,
    symbol: &str,
    lo: i64,
    hi: i64,
) -> Result<Vec<OpenInterest>> {
    let out = samples(db, p, symbol, lo, hi)
        .await?
        .into_iter()
        .map(|s| OpenInterest {
            ts: s.ts,
            value: s.value,
            visible_at: None,
        })
        .collect::<Vec<_>>();
    OpenInterest::validate(&out)?;
    Ok(out)
}

pub(super) async fn bars(
    db: &Store,
    p: &Provider,
    symbol: &str,
    step: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    ensure!(
        step.is_multiple_of(60)
            && step > 0
            && end <= Utc::now().timestamp()
            && end - start <= RETAIN,
        "推送仅提供最近 7 天已收盘的整分钟线"
    );
    let values: Vec<(i64, Json<Bar>)> = sqlx::query_as(
        "SELECT ts,payload FROM feed_observations
        WHERE provider=? AND symbol=? AND step=60 AND ts>? AND ts<=? ORDER BY ts",
    )
    .bind(p.id()?)
    .bind(symbol)
    .bind(start)
    .bind(end)
    .fetch_all(&db.market)
    .await?;
    let mut bars = Vec::with_capacity(values.len());
    for (ts, Json(bar)) in values {
        ensure!(bar.ts == ts, "推送时间不符");
        bar.validate(60)?;
        bars.push(bar);
    }
    check_range(&bars, 60, start, end)?;
    if step != 60 {
        bars = tape::aggregate(bars, 60, step, start, end);
        check_range(&bars, step, start, end)?;
    }
    Ok(bars)
}
