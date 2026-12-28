//! Historical markers are projections of the native engine. They make no
//! entries in the task queue or paper ledger.
use super::{Api, market};
use crate::{
    config::{JOB_FORMAT, Job},
    domain::fingerprint,
    engine::Engine,
    exchange,
    market::Dataset,
    storage::Store,
    workbench::{
        calibration,
        replay::{Research, Settings},
        tape::Source,
    },
    workspace::Access,
};
use anyhow::{Result, ensure};
use axum::{Extension, Json, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

static PERMITS: Semaphore = Semaphore::const_new(2);
#[derive(Deserialize)]
pub(super) struct Input {
    exchange: Option<String>,
    symbol: String,
    profile: Value,
    #[serde(default)]
    start: i64,
    #[serde(default)]
    end: i64,
    #[serde(default)]
    sample_seconds: u32,
    visible: Option<[i64; 2]>,
}

pub(super) async fn signals(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(q): Json<Input>,
) -> Api<Json<Value>> {
    let tape = market::source(&db, &a, &h)?;
    let Ok(_slot) = PERMITS.try_acquire() else {
        return Ok(Json(json!({"status":"busy"})));
    };
    validate_range(&q)?;
    if calibration::selected(&q.profile) {
        if !matches!(tape, Source::Public) {
            return Err(anyhow::anyhow!("校准历史多空请切至对应交易所的公开行情").into());
        }
        let request = calibration::directions::Query {
            venue: tape.venue(q.exchange.as_deref())?,
            symbol: q.symbol,
            profile: q.profile,
            start: q.start,
            end: q.end,
        };
        return Ok(Json(request.page(&db, &a, q.visible).await?));
    }
    Ok(Json(compute(tape, q, false).await?))
}

pub(super) async fn preview(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(mut q): Json<Input>,
) -> Api<Json<Value>> {
    let tape = market::source(&db, &a, &h)?;
    let step = match &tape {
        Source::File { archive, .. } => archive.interval_secs,
        _ => 60,
    };
    let (begin, end) = tape.range(market::now() - 6);
    let step = i64::from(step);
    if step <= 0 {
        return Err(anyhow::anyhow!("行情周期无效").into());
    }
    q.end = end / step * step;
    q.start = (q.end - step).max(begin);
    q.sample_seconds = 60;
    let _slot = PERMITS.acquire().await.map_err(anyhow::Error::from)?;
    validate_range(&q)?;
    Ok(Json(compute(tape, q, true).await?))
}

fn validate_range(q: &Input) -> Result<()> {
    ensure!(
        q.start >= 0 && q.end > q.start && q.end <= 253402300799 && q.end - q.start <= 31 * 86400,
        "历史信号区间无效"
    );
    Ok(())
}

async fn compute(tape: Source, q: Input, preview: bool) -> Result<Value> {
    let (begin, stop) = tape.range(market::now());
    let interval = match &tape {
        Source::File { archive, .. } => archive.interval_secs,
        _ => q.sample_seconds,
    };
    ensure!(
        interval > 0 && matches!(q.sample_seconds, 10 | 60 | 300),
        "采样间隔无效"
    );
    let step = i64::from(interval);
    let from = (q.start.max(begin) + step - 1) / step * step;
    let until = q.end.min(stop) / step * step;
    let mut page = json!({"status":"ready","symbol":q.symbol,"profile_id":q.profile["id"],"profile_fingerprint":fingerprint(&q.profile)?,
        "start":q.start,"end":q.end,"sample_seconds":interval,"timing":q.profile["rules"].get("timing").unwrap_or(&q.profile["score_timing"]),
        "bucket_seconds":q.profile["rules"]["minutes"].as_u64().or(q.profile["decision_rules"]["minutes"].as_u64()).unwrap_or(5).min(1440)*60,
        "note":format!("{} 秒采样 · 条件候选",interval),"rows":[]});
    if from >= until {
        return Ok(page);
    }
    let data = Research {
        exchange: tape.venue(q.exchange.as_deref())?,
        from,
        until,
        symbol: q.symbol,
        profile: q.profile,
        sample_seconds: interval,
        start: String::new(),
        end: String::new(),
        revision: None,
        rolling_snapshot: false,
        signal_version: None,
        signal_source: Default::default(),
        playback: None,
        runtime: None,
        evaluation_ms: None,
        research_settings: Settings::default(),
        source: tape.key().into(),
    };
    let (plan, simulation) = data.compile()?;
    crate::workbench::interest::supported(data.source == "public", &data.exchange, &plan.library)?;
    let inst = tape.instrument(&data.exchange, &data.symbol).await?;
    let (first, warmup_5m) = data.warmup(&tape, &plan, &inst).await?;
    ensure!(
        (until - first) / step <= 300_000,
        "信号历史过长，请缩小图表范围"
    );
    let bars = tape.bars(&inst, interval, interval, first, until).await?;
    crate::workbench::replay::check_range(&bars, interval, first, until)?;
    let cross = crate::workbench::cross::collect(
        &tape,
        &inst,
        &plan.strategy,
        data.first(&tape, &plan)?,
        until,
    )
    .await?;
    let open_interest = crate::workbench::interest::collect(
        &tape,
        &inst,
        &plan.library,
        data.first(&tape, &plan)?,
        until,
        None,
    )
    .await?;
    let job = Job {
        format: JOB_FORMAT.into(),
        strategy: plan.strategy.clone(),
        instrument: inst,
        simulation,
        basis: None,
        data: Dataset {
            open_interest,
            ordered: None,
            replacements: vec![],
            cross,
            version: "图表候选".into(),
            interval_secs: interval,
            events: vec![],
            references: Default::default(),
            archive: None,
            trade_from: Some(from),
            warmup_5m,
            bars,
        },
    };
    tokio::task::spawn_blocking(move||{
        if preview {return crate::engine::preview(&job,&plan);}
        let mut engine=Engine::new(&job,&plan);
        let mut rows=vec![];
        for &bar in &job.data.bars{
            let result=exchange::replay_step(&mut engine,&job,&plan,bar)?;
            if let Some(s)=result.signal{
                rows.push(json!({"ts":s.ts,"side":s.side.sign(),"price":bar.close,"allowed":s.allowed,
                    "ordered":result.orders.iter().any(|o|o.action.increase()),"sample_seconds":interval,"simulated":true}));
            }
        }
        page["rows"]=Value::Array(rows);
        Ok(page)
    }).await?
}
