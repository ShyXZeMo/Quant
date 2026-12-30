//! Historical markers are projections of the native engine. They make no
//! entries in the task queue or paper ledger.
use super::{Api, market};
use crate::{
    config::{JOB_FORMAT, Job},
    domain::fingerprint,
    engine::Engine,
    exchange,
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
    #[serde(default)]
    aggregate_exchanges: Option<crate::exchange::venue::MarketGroup>,
    /// 独立信号价格、成交量、持仓量。custom.exchanges 只包含选中的交易所。不能与旧版附加列表并用。
    data_sources: Option<crate::market::sources::DataSources>,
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
        let (selected, legacy) = crate::workbench::profile::selection(
            &q.profile,
            q.data_sources,
            q.aggregate_exchanges,
        )?;
        if !legacy.is_empty() {
            return Err(anyhow::anyhow!("精细分仓请使用独立行情配置").into());
        }
        // A requested override can render a matching cached projection, but
        // the queue only admits the exact saved profile. Do not modify it on disk.
        let mut profile = q.profile;
        if selected != crate::workbench::profile::data_sources(&profile)? {
            if let Some(settings) = selected {
                profile["data_sources"] = json!(settings);
            } else if let Some(fields) = profile.as_object_mut() {
                fields.remove("data_sources");
            }
        }
        if !matches!(tape, Source::Public) {
            return Err(anyhow::anyhow!("校准历史多空请切至对应交易所的公开行情").into());
        }
        let request = calibration::directions::Query {
            venue: tape.venue(q.exchange.as_deref())?,
            symbol: q.symbol,
            profile,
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
    // Reject oversized chart queries before loading independent histories.
    ensure!(
        (until - from) / step <= 300_000,
        "信号历史过长，请缩小图表范围"
    );
    let (data_sources, aggregate_exchanges) =
        crate::workbench::profile::selection(&q.profile, q.data_sources, q.aggregate_exchanges)?;
    let data = Research {
        market_sources: None,
        data_sources,
        aggregate_exchanges,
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
    let inst = tape.instrument(&data.exchange, &data.symbol).await?;
    let (first, mut snapshot) = data.seed_data(&tape, &plan, &inst, None).await?;
    ensure!(
        (until - first) / step <= 300_000,
        "信号历史过长，请缩小图表范围"
    );
    let bars = tape.bars(&inst, interval, interval, first, until).await?;
    crate::workbench::replay::check_range(&bars, interval, first, until)?;
    snapshot.bars = bars;
    snapshot.version = "图表候选".into();
    let job = Job {
        format: JOB_FORMAT.into(),
        strategy: plan.strategy.clone(),
        instrument: inst,
        simulation,
        basis: None,
        data: snapshot,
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
