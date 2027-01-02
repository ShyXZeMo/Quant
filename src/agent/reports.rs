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
    summary_only: bool,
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
            (j.status='completed' AND EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)) AS summary_only,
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
            run.aggregate_exchanges.clone(),
            serde_json::to_string(&(&run.data_sources, run.profile.get("backfill_exchanges")))?,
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
        items.push(json!({"job_id":row.id,"summary_only":row.summary_only,"strategy_id":run.profile["id"],"revision":run.revision,"fingerprint":report::strategy_fingerprint(&run.profile),
            "source":run.source,"exchange":run.exchange,"symbol":run.symbol,"start":run.start,
            "end":run.end,"sample_seconds":run.sample_seconds,"signal_source":run.signal_source,"backfill_exchanges":run.profile.get("backfill_exchanges"),"data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,"runtime":run.runtime,
            "market_sources":run.market_sources.as_ref().map(|m|m.label()),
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
    EntryReview,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntryModel {
    /// 本次回测冻结的止损轨道因子 ID。
    factor: String,
    /// 每次入场独立核算的名义额，单位 USDT。
    notional: f64,
    /// 入场与止损按不利方向偏移的最小价格跳数。
    slip_ticks: u16,
    /// 止盈费率，单位基点。1.6 表示 0.016%。
    target_fee_bps: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Detail {
    job_id: String,
    /// profile 是本次冻结配置，daily 是逐日盯市权益，entry_review 是逐次入场独立核算。
    section: Section,
    /// 仅 entry_review 时提供。使用报告原始归档，不更改账户回测结果。
    review: Option<EntryModel>,
    /// 上一页返回的 before。省略时从最新一页开始。
    before: Option<u64>,
    /// 1 至 50 条，信号证据最多 10 条。
    limit: Option<u32>,
}

pub(super) async fn detail(ctx: &Context<'_>, q: Detail) -> Result<Value> {
    ensure!(
        matches!(q.section, Section::EntryReview) == q.review.is_some(),
        "仅逐次入场独立核算需要 review 参数"
    );
    let run = research::run(ctx, &q.job_id).await?;
    if matches!(q.section, Section::Profile) {
        return Ok(
            json!({"profile":run.profile,"revision":run.revision,"fingerprint":report::strategy_fingerprint(&run.profile),"settings":run.research_settings,
            "sample_seconds":run.sample_seconds,"signal_source":run.signal_source,"backfill_exchanges":run.profile.get("backfill_exchanges"),"data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,
            "market_sources":run.market_sources.as_ref().map(|m|m.label()),
            "runtime":run.runtime,"trade_archive":run.trade_archive(),"playback":run.playback,
            "source":run.source,"exchange":run.exchange,"symbol":run.symbol,"start":run.start,"end":run.end}),
        );
    }
    let row = ctx
        .db
        .job(ctx.access(), &q.job_id)
        .await?
        .context("找不到回测记录")?;
    let summary = row.summary.context("回测未完成")?;
    if matches!(q.section, Section::Summary) {
        let mut details = report::basic(&summary);
        details["playback"] = json!(run.playback);
        details["summary_only"] = json!(row.summary_only);
        if row.summary_only {
            details["notes"] = json!([report::SUMMARY_NOTE]);
        }
        return Ok(details);
    }
    ensure!(!row.summary_only, "{}", report::SUMMARY_NOTE);
    let dir = ctx
        .db
        .report_path(ctx.access(), &q.job_id)
        .await?
        .context("找不到回测报告")?;
    let limit = q.limit.unwrap_or(10);
    ensure!((1..=50).contains(&limit), "每页读取 1 至 50 条");
    if let Some(spec) = q.review {
        let input = report::entry_review::Review {
            id: q.job_id,
            factor: spec.factor,
            notional: spec.notional,
            slip_ticks: spec.slip_ticks,
            target_fee_bps: spec.target_fee_bps,
        };
        let root = ctx.db.workspace(&ctx.access().workspace).join("inputs");
        let slot = report::entry_review::SLOTS
            .try_acquire()
            .context("正在复核其他报告，请稍后重试")?;
        return tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let data = report::entry_review::calculate(&dir, &root, &run, input)?;
            review_page(data, q.before, limit)
        })
        .await?;
    }
    tokio::task::spawn_blocking(move || match q.section {
        Section::Daily => report::pages::daily(&dir, &summary, q.before, limit),
        Section::Signals | Section::Fills => {
            report::pages::rows(&dir, matches!(q.section, Section::Signals), q.before, limit)
        }
        _ => unreachable!(),
    })
    .await?
}

fn review_page(mut data: Value, before: Option<u64>, limit: u32) -> Result<Value> {
    let rows = data["rows"]
        .as_array_mut()
        .context("逐笔复核缺少入场记录")?;
    let total = rows.len() as u64;
    let end = before.unwrap_or(total);
    ensure!(end <= total, "分页位置无效");
    let start = end.saturating_sub(u64::from(limit));
    rows.truncate(end as usize);
    rows.drain(..start as usize);
    data["total"] = json!(total);
    data["before"] = json!(start);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_entries_are_paged_without_changing_order_or_accounting() -> Result<()> {
        let data = json!({"rows":[1,2,3,4,5],"archive":"immutable"});
        let latest = review_page(data.clone(), None, 3)?;
        assert_eq!(
            latest,
            json!({"rows":[3,4,5],"total":5,"before":2,"archive":"immutable"})
        );
        let first = review_page(data.clone(), latest["before"].as_u64(), 3)?;
        assert_eq!(first["rows"], json!([1, 2]));
        assert_eq!(first["before"], 0);
        assert!(review_page(data, Some(6), 3).is_err());
        Ok(())
    }
}
