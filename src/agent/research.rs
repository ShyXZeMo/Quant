//! One catalog snapshot and one closed-candle boundary per research batch.
//! The existing queue owns downloads, deduplication, leases and computation.
use super::{
    Context, Empty,
    catalog::{self, Changes},
};
use crate::{
    jobs::Reservation,
    workbench::{
        catalog::Catalog,
        follow,
        replay::{self, Request, Research, Settings},
        tape::Source,
    },
};
use anyhow::{Context as _, Result, ensure};
use chrono::Utc;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Variant {
    /// 给出 source 时等于源码中的 strategy ID，可以尚未保存。
    strategy_id: String,
    /// 完整 QXS 1 源码。临时编译为本次快照，不修改策略库。禁止同时传 changes。
    source: Option<String>,
    /// 取一次可见回测的原策略快照，执行成本等可单独设置。
    source_job_id: Option<String>,
    /// 临时覆盖 QXS 的 input，支持同一脚本提交不同参数。
    #[serde(default)]
    parameters: crate::strategy::script::Parameters,
    /// 可选，要求编译结果与 strategy_check 返回的 fingerprint 一致。
    expected_fingerprint: Option<String>,
    /// 临时修改，例如 {"/rules/leverage":2}，不写入策略库。
    #[serde(default)]
    changes: Changes,
    /// 回测专用本金、杠杆、名义金额或凯利样本。
    settings: Option<Settings>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    /// strategy_list 返回的当前版本。
    revision: u64,
    /// 1 至 32 组。同一策略可以带不同参数。
    variants: Vec<Variant>,
    /// public 为公开行情，sample 为合成样本，也可以指定当前工作区归档 ID。
    source: String,
    /// gate、bitget、okx 或 binance。省略用 gate 或归档所属平台。
    exchange: Option<String>,
    /// 默认从每条策略读取，显式指定时必须与策略匹配。
    symbol: Option<String>,
    /// 从最后一根已收盘 K 线倒推，默认 7 天。与 start、end 互斥。
    days: Option<u16>,
    /// 覆盖全组共同可用历史，与 days、start、end 互斥。
    #[serde(default)]
    all_history: bool,
    /// UTC 起点，YYYY-MM-DD 或 YYYY-MM-DDTHH:MM，须同时给出 end。
    start: Option<String>,
    /// UTC 截止时间，不允许将来数据。
    end: Option<String>,
    /// 可指定 Gate、Bitget、OKX 或 Binance 作为公开行情来源。
    signal_source: Option<crate::workbench::replay::SignalSource>,
    /// 兼容旧版附加交易所列表。新配置使用 data_sources。
    #[serde(default)]
    aggregate_exchanges: Option<crate::exchange::venue::MarketGroup>,
    /// 独立选择信号价格、成交量、持仓量。custom 聚合所有所选市场，priority 按 exchanges 顺序取首个可用市场。不能与旧版附加列表并用。
    data_sources: Option<crate::market::sources::DataSources>,
    /// 仅精细分仓，固定工作区的原始归档，不改用更新的公开行情。
    #[serde(default)]
    workspace_snapshot: bool,
    /// 普通策略使用工作区逐笔归档时指定数据集 ID，和 signal_source 互斥。
    trade_archive: Option<String>,
    /// 历史采样为 1、5、10、30、60 或 300 秒。缺少逐笔数据时返回估算标记。
    sample_seconds: Option<u32>,
    runtime: Option<crate::market::policy::Runtime>,
    /// 只接受币安合约已发布日档。须使用固定区间和 60 或 300 秒采样，不回退至实时接口。
    #[serde(default)]
    require_daily: bool,
    /// 仅单个方案可开启。首次完成后固定起点，后台只计算新增行情。
    #[serde(default)]
    follow: bool,
}

impl Batch {
    fn window(
        &self,
        tape: &Source,
        now: i64,
        profiles: &[Value],
        library: &Value,
    ) -> Result<(String, String, u32)> {
        let mut first = 0;
        let mut last = now;
        let mut grid = 1u32;
        let mut preferred = 60;
        for p in profiles {
            let id = self
                .trade_archive
                .as_deref()
                .or_else(|| p["projection"]["dataset"].as_str());
            if let Some(id) = id {
                let data = library
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["id"] == id))
                    .context("工作区中未找到指定逐笔归档")?;
                preferred = data["interval"].as_u64().context("缺少归档周期")? as u32;
                if self.signal_source.is_none() {
                    first = first.max(data["start"].as_i64().context("缺少归档起点")?);
                    last = last.min(data["until"].as_i64().context("缺少归档截止时间")?);
                    grid = grid.max(preferred);
                    continue;
                }
            }
            let venue = self
                .signal_source
                .and_then(replay::SignalSource::venue)
                .or(self.exchange.as_deref())
                .unwrap_or("gate");
            grid = grid.max(
                if self.signal_source.is_some() || matches!(tape, Source::Public) {
                    replay::public_step(venue, 1)
                } else if matches!(tape, Source::Sample) {
                    10
                } else {
                    1
                },
            );
        }
        let step = match tape {
            Source::File { archive, .. } => {
                ensure!(!self.follow, "归档不支持自动回测");
                ensure!(
                    self.sample_seconds
                        .is_none_or(|s| s == archive.interval_secs),
                    "采样周期应等于归档周期"
                );
                archive.interval_secs
            }
            _ => self.sample_seconds.unwrap_or(preferred),
        };
        ensure!(step > 0, "采样周期无效");
        if self.all_history {
            ensure!(
                self.days.is_none() && self.start.is_none() && self.end.is_none(),
                "全部历史不能另设天数或日期"
            );
        }
        match (&self.start, &self.end) {
            (Some(start), Some(end)) => {
                ensure!(self.days.is_none(), "请使用固定区间或最近天数中的一种");
                Ok((start.clone(), end.clone(), step))
            }
            (None, None) => {
                let days = self.days.unwrap_or(7);
                ensure!(days > 0, "天数必须大于零");
                let width = i64::from(step.max(grid));
                let end = tape.range(now).1.min(last) / width * width;
                let start = (end - i64::from(days) * 86400).max(first);
                ensure!(start < end, "没有共同的已收盘行情");
                Ok((replay::input_stamp(start)?, replay::input_stamp(end)?, step))
            }
            _ => anyhow::bail!("请同时指定区间的起点和终点"),
        }
    }
}
pub(super) async fn submit(ctx: &Context<'_>, q: Batch) -> Result<Value> {
    if q.require_daily {
        ensure!(
            !q.follow
                && !q.all_history
                && q.source == "public"
                && q.exchange.as_deref() == Some("binance")
                && q.start.is_some()
                && q.end.is_some()
                && q.days.is_none()
                && matches!(q.sample_seconds, Some(60 | 300))
                && q.signal_source.is_none()
                && q.aggregate_exchanges.as_ref().is_none_or(|g| g.is_empty())
                && q.data_sources
                    .as_ref()
                    .is_none_or(|s| s == &Default::default())
                && q.trade_archive.is_none(),
            "币安日档需要 public、binance、固定起止时间及 60 或 300 秒采样，不能开启自动回测或混用行情源"
        );
    }
    ensure!(
        (1..=32).contains(&q.variants.len()),
        "每批提交 1 至 32 个方案"
    );
    ensure!(
        !q.follow || q.variants.len() == 1,
        "开启自动回测请每次指定一个方案"
    );
    let c = Catalog::load(ctx.db, ctx.access(), None).await?;
    ensure!(c.revision == q.revision, "策略版本已变化，请重新读取");
    ensure!(
        q.signal_source.is_none() || q.trade_archive.is_none(),
        "逐笔归档与公开行情不能同时指定"
    );
    let tape = if q.signal_source.is_some() || q.trade_archive.is_some() {
        Source::Public
    } else {
        Source::open(ctx.db, ctx.access(), &q.source)?
    };
    let now = Utc::now().timestamp() - if q.follow { follow::PUBLISH_DELAY } else { 0 };
    let library = crate::workbench::calibration::library(ctx.db, &ctx.access().workspace);
    ensure!(
        !q.workspace_snapshot
            || (!q.follow
                && !q.require_daily
                && q.signal_source.is_none()
                && q.trade_archive.is_none()
                && q.source == "public"),
        "原始快照请使用 public，不能与其他行情或自动回测混用"
    );
    let mut profiles = Vec::with_capacity(q.variants.len());
    for (i, v) in q.variants.iter().enumerate() {
        let snapshot = catalog::snapshot(ctx, &v.strategy_id, v.source_job_id.as_deref()).await?;
        let (p, _) = catalog::build(
            &c,
            &v.strategy_id,
            v.source.as_deref(),
            snapshot.as_ref().map(|r| &r.profile),
            &v.parameters,
            &v.changes,
        )
        .with_context(|| format!("第 {} 个策略编译失败", i + 1))?;
        if let Some(expected) = &v.expected_fingerprint {
            ensure!(
                *expected == crate::domain::fingerprint(&p)?,
                "第 {} 个策略与预期指纹不一致",
                i + 1
            );
        }
        profiles.push(p);
    }
    let (start, end, step) = q.window(&tape, now, &profiles, &library)?;
    let mut runs = Vec::with_capacity(q.variants.len());

    for (i, (v, profile)) in q.variants.into_iter().zip(profiles).enumerate() {
        let symbol = q
            .symbol
            .clone()
            .unwrap_or_else(|| catalog::symbol(&profile).to_owned());
        match &tape {
            Source::Sample => ensure!(
                matches!(symbol.as_str(), "ETH_USDT" | "BTC_USDT" | "SOL_USDT"),
                "示例行情只支持 ETH、BTC 和 SOL"
            ),
            Source::File { archive, .. } => {
                ensure!(archive.instrument.symbol == symbol, "策略合约与归档不一致")
            }
            _ => (),
        }
        let request = Request {
            start: start.clone(),
            end: end.clone(),
            symbol,
            exchange: q.exchange.clone(),
            revision: Some(c.revision),
            profile: Some(profile),
            workspace_snapshot: q.workspace_snapshot,
            research_settings: v.settings,
            sample_seconds: Some(step),
            runtime: q.runtime,
            signal_source: q.signal_source,
            data_sources: q.data_sources.clone(),
            require_daily: q.require_daily,
            aggregate_exchanges: q.aggregate_exchanges.clone(),
            trade_archive: q.trade_archive.clone(),
            all_history: q.all_history,
            ..Default::default()
        };
        let mut run = Research::resolve(ctx.db, ctx.access(), &tape, request, now).await?;
        if !q.follow {
            run.select_daily_history(now)?;
        }
        ensure!(
            !q.require_daily || run.binance_daily(),
            "第 {} 个策略或区间不适用币安合约日档，未提交整批回测",
            i + 1
        );
        runs.push(run);
    }
    // A linked contract may have a shorter history. All candidates in the
    // batch trade over the intersection of their valid windows.
    let first = runs.iter().map(|r| r.from).max().context("没有可用方案")?;
    let last = runs.iter().map(|r| r.until).min().context("没有可用方案")?;
    ensure!(first < last, "各方案没有共同可用的行情区间");
    let mut keys = HashSet::new();
    for (i, run) in runs.iter_mut().enumerate() {
        if q.all_history {
            let shifted = run.from != first || run.until != last;
            run.from = first;
            run.until = last;
            run.start = replay::input_stamp(first)?;
            run.end = replay::input_stamp(last)?;
            if shifted {
                crate::workbench::calibration::resize(ctx.db, &ctx.access().workspace, run)?;
            }
        }
        ensure!(
            keys.insert(run.key()?),
            "第 {} 个方案与前面的方案重复",
            i + 1
        );
    }
    if q.all_history {
        ctx.grant.current(ctx.db).await?;
    }
    let purpose = if q.follow {
        Reservation::Follow
    } else {
        Reservation::Once
    };
    let result = ctx
        .db
        .reserve_group(ctx.access(), &runs, true, purpose)
        .await?;
    let jobs:Vec<_>=result.into_iter().zip(&runs).enumerate().map(|(index,((id,created),run))|
        json!({"index":index,"job_id":id,"strategy_id":run.profile["id"],"fingerprint":crate::workbench::report::strategy_fingerprint(&run.profile),"symbol":run.symbol,"exchange":run.exchange,"source":run.source,"signal_source":run.signal_source,"backfill_exchanges":run.profile.get("backfill_exchanges"),"data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,"trade_archive":run.trade_archive(),"sample_seconds":run.sample_seconds,"playback":run.playback,"created":created})).collect();
    Ok(
        json!({"revision":c.revision,"source":runs[0].source,"exchange":runs[0].exchange,"start":runs[0].start,"end":runs[0].end,"timezone":"UTC",
        "sample_seconds":runs[0].sample_seconds,"requested_seconds":step,"follow":q.follow,"jobs":jobs,"next":"backtest_results"}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Id {
    pub job_id: String,
}

pub(super) async fn run(ctx: &Context<'_>, id: &str) -> Result<Research> {
    let data: String = sqlx::query_scalar(
        "SELECT metadata FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0",
    )
    .bind(&ctx.access().workspace)
    .bind(id)
    .fetch_optional(&ctx.db.app)
    .await?
    .context("此工作区没有该回测")?;
    crate::workbench::report::decode(&data)
}

pub(super) async fn cancel(ctx: &Context<'_>, q: Id) -> Result<Value> {
    run(ctx, &q.job_id).await?;
    let cancelled = ctx.db.cancel(ctx.access(), &q.job_id).await?;
    Ok(json!({"job_id":q.job_id,"cancelled":cancelled}))
}
pub(super) async fn follows(ctx: &Context<'_>, _: Empty) -> Result<Value> {
    let rows = follow::list(ctx.db, ctx.access()).await?;
    Ok(json!({"total":rows.len(),"follows":rows.into_iter().take(64).collect::<Vec<_>>() }))
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Change {
    Pause,
    Resume,
    Save,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Control {
    job_id: String,
    action: Change,
}
pub(super) async fn change(ctx: &Context<'_>, q: Control) -> Result<Value> {
    match q.action {
        Change::Save => Ok(json!({"job_id":follow::save(ctx.db,ctx.access(),&q.job_id).await?})),
        action => {
            follow::control(
                ctx.db,
                ctx.access(),
                &q.job_id,
                matches!(action, Change::Resume),
            )
            .await
        }
    }
}
