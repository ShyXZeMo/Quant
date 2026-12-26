//! Summaries use a single bounded, workspace-scoped query. Load the
//! requested evidence page only, never a full browser chart.
use super::{Context, research};
use crate::{backtest::Summary, workbench::report};
use anyhow::{Context as _, Result, ensure};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Results {
    /// 最多 32 个任务，按传入顺序返回。省略时取最近 8 个。
    #[serde(default)]
    job_ids: Vec<String>,
    /// 只用于翻查历史，不能与 job_ids 同时使用。
    #[serde(default)]
    offset: u32,
    /// 仅翻查历史时按策略 ID 过滤。
    strategy_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    status: String,
    created: i64,
    done: i64,
    total: i64,
    error: Option<String>,
    phase: Option<String>,
    reused: Option<i64>,
    fetched: Option<i64>,
    metadata: String,
    #[sqlx(json(nullable))]
    summary: Option<Summary>,
}

pub(super) async fn results(ctx: &Context<'_>, q: Results) -> Result<Value> {
    let n = q.job_ids.len();
    ensure!(
        n <= 32 && q.job_ids.iter().collect::<HashSet<_>>().len() == n,
        "请传入最多 32 个不同的回测 ID"
    );
    ensure!(
        n == 0 || q.offset == 0 && q.strategy_id.is_none(),
        "指定任务 ID 后不再使用历史筛选"
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT j.id,j.status,j.created,j.done,j.total,j.error,j.summary,
            d.metadata,m.phase,m.reused,m.fetched
        FROM jobs j JOIN desk_runs d ON d.job_id=j.id AND d.workspace=j.workspace
        LEFT JOIN desk_market_jobs m ON m.job_id=j.id
        WHERE j.workspace=?1 AND d.hidden=0
        AND (?2 IS NULL OR j.id IN (SELECT value FROM json_each(?2)))
        AND (?3 IS NULL OR json_extract(d.metadata,'$.profile.id')=?3)
        ORDER BY j.created DESC,j.rowid DESC LIMIT ?4 OFFSET ?5",
    )
    .bind(&ctx.access().workspace)
    .bind((n > 0).then_some(sqlx::types::Json(&q.job_ids)))
    .bind(q.strategy_id)
    .bind(if n == 0 { 8 } else { 32 })
    .bind(q.offset)
    .fetch_all(&ctx.db.app)
    .await?;
    ensure!(n == 0 || n == rows.len(), "当前工作区没有全部指定的回测");
    let mut items = Vec::new();
    let mut markets = HashSet::new();
    let mut tapes = HashSet::new();
    let mut clocks = HashSet::new();
    let mut capitals = HashSet::new();
    let mut complete = 0;
    for row in rows {
        let run = report::decode(&row.metadata)?;
        clocks.insert(serde_json::to_string(&(run.runtime, run.playback))?);
        markets.insert((
            run.exchange.clone(),
            run.symbol.clone(),
            run.source.clone(),
            run.signal_source
                .and_then(crate::workbench::replay::SignalSource::venue),
            run.from,
            run.until,
            run.sample_seconds,
        ));
        let metrics=row.summary.as_ref().map(|s|{
            complete+=1;
            tapes.insert(s.tape_sha256.clone());
            capitals.insert(s.capital.to_bits());
            let result=report::basic(s);
            json!({"capital":s.capital,"ending":s.equity,"net_pnl":result["net_pnl"],"return_pct":s.return_pct,
                "max_drawdown_pct":s.max_drawdown_pct,"trades":s.closed_trades,"win_rate_pct":result["win_rate_pct"],
                "fees":s.fees,"funding":s.funding,"unrealized":s.unrealized,"open_at_end":result["open_at_end"],
                "liquidations":s.maintenance_calls,"tape_sha256":s.tape_sha256,"strategy_sha256":s.strategy_sha256})
        });
        items.push(json!({"job_id":row.id,"strategy_id":run.profile["id"],"revision":run.revision,
            "source":run.source,"exchange":run.exchange,"symbol":run.symbol,"start":run.start,
            "end":run.end,"sample_seconds":run.sample_seconds,"signal_source":run.signal_source,"runtime":run.runtime,
            "trade_archive":run.trade_archive(),"playback":run.playback,"status":row.status,"created":row.created,
            "phase":row.phase,"cached_bars":row.reused,"fetched_bars":row.fetched,
            "done":row.done,"total":row.total,"error":row.error,"metrics":metrics}));
    }
    if n > 0 {
        items.sort_by_key(|v| q.job_ids.iter().position(|id| v["job_id"] == *id));
    }
    let finished = complete == items.len() && complete > 0;
    let same_window = markets.len() == 1;
    let same_tape = finished && tapes.len() == 1;
    let same_capital = finished && capitals.len() == 1;
    Ok(
        json!({"completed":complete,"same_market_and_window":same_window,
        "same_tape":same_tape,"same_playback":clocks.len()==1,"same_capital":same_capital,"timezone":"UTC","jobs":items}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Section {
    Profile,
    Summary,
    Signals,
    Fills,
    Daily,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Detail {
    job_id: String,
    /// profile 是本次冻结配置，daily 是逐日盯市权益。
    section: Section,
    /// 上一页返回的 before。省略时从最新一页开始。
    before: Option<u64>,
    /// 1 至 50 条，信号证据最多 10 条。
    limit: Option<u32>,
}

pub(super) async fn detail(ctx: &Context<'_>, q: Detail) -> Result<Value> {
    let run = research::run(ctx, &q.job_id).await?;
    if matches!(q.section, Section::Profile) {
        return Ok(
            json!({"profile":run.profile,"revision":run.revision,"settings":run.research_settings,
            "sample_seconds":run.sample_seconds,"signal_source":run.signal_source,
            "runtime":run.runtime,"trade_archive":run.trade_archive(),"playback":run.playback,
            "source":run.source,"exchange":run.exchange,"symbol":run.symbol,"start":run.start,"end":run.end}),
        );
    }
    let summary = ctx
        .db
        .job(ctx.access(), &q.job_id)
        .await?
        .and_then(|r| r.summary)
        .context("回测未完成")?;
    if matches!(q.section, Section::Summary) {
        let mut details = report::basic(&summary);
        details["playback"] = json!(run.playback);
        return Ok(details);
    }
    let dir = ctx
        .db
        .report_path(ctx.access(), &q.job_id)
        .await?
        .context("找不到回测报告")?;
    let limit = q.limit.unwrap_or(10);
    ensure!((1..=50).contains(&limit), "每页读取 1 至 50 条");
    tokio::task::spawn_blocking(move || match q.section {
        Section::Daily => report::pages::daily(&dir, &summary, q.before, limit),
        Section::Signals | Section::Fills => {
            report::pages::rows(&dir, matches!(q.section, Section::Signals), q.before, limit)
        }
        _ => unreachable!(),
    })
    .await?
}
