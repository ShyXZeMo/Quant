//! Strategy-based execution uses account-bound immutable inputs. Drafts are
//! distinct from research jobs and confer no permission to submit orders.
mod activation;
use super::{
    accounts::{Account, uid},
    assignments::{Prepared, Start},
    catalog::Catalog,
    quotes,
    replay::Research,
};
use crate::{
    config::Simulation,
    exchange::private::PositionMode,
    storage::Store,
    strategy::{Sizing, Strategy},
    workspace::Access,
};
pub(super) use activation::{activation_data, start_job};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{SqliteConnection, types::Json};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Direct {
    pub(crate) strategy_id: String,
    pub(crate) revision: u64,
    pub(crate) symbol: String,
    pub(crate) sample_seconds: u32,
    pub(crate) evaluation_ms: Option<u32>,
    pub(crate) runtime: Option<crate::market::policy::Runtime>,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) signal_source: super::replay::SignalSource,
    #[serde(default)]
    pub(crate) aggregate_exchanges: Option<crate::exchange::venue::MarketGroup>,
    /// 独立选择信号价格、成交量、持仓量。custom 聚合所有所选市场，priority 按 exchanges 顺序取首个可用市场。不能与旧版附加列表并用。
    pub(crate) data_sources: Option<crate::market::sources::DataSources>,
}

impl Direct {
    pub(crate) async fn resolve(self, db: &Store, a: &Access) -> Result<Research> {
        ensure!(
            matches!(self.source.as_str(), "sample" | "public"),
            "直接启动请选择公开行情或示例行情"
        );
        ensure!(
            crate::market::policy::SAMPLES.contains(&self.sample_seconds),
            "采样周期请选 1、5、10、30、60 或 300 秒"
        );
        ensure!(
            matches!(self.evaluation_ms, None | Some(20 | 200)),
            "盘中评估间隔仅支持 20 或 200 毫秒"
        );
        ensure!(
            self.evaluation_ms.is_none()
                || self
                    .runtime
                    .is_none_or(|r| r.evaluation == crate::market::policy::Evaluation::Auto),
            "请只指定一种评估频率"
        );
        ensure!(quotes::symbol_ok(&self.symbol), "合约代码无效");
        if self.source == "sample" {
            ensure!(
                [10, 60, 300].contains(&self.sample_seconds),
                "示例行情支持 10、60、300 秒"
            );
            ensure!(
                self.runtime.is_none_or(|r| !r.evaluation.intrabar()
                    && r.matching != crate::market::policy::Matching::Trades),
                "示例模拟没有真实逐笔成交，请选择公开行情或使用收盘评估和 K 线撮合"
            );
            ensure!(
                matches!(self.symbol.as_str(), "ETH_USDT" | "BTC_USDT" | "SOL_USDT"),
                "示例行情只有 ETH、BTC 和 SOL"
            );
        }
        let library = Catalog::load(db, a, None).await?;
        ensure!(
            library.revision == self.revision,
            "策略库已更新，请重新选择策略"
        );
        let profile = library
            .find(&self.strategy_id)
            .context("请选择已保存的策略")?
            .clone();
        // The account fixes the venue during preparation. Only the execution
        // worker decides the warm-up boundary, after accepting a launch.
        let (data_sources, aggregate_exchanges) =
            super::profile::selection(&profile, self.data_sources, self.aggregate_exchanges)?;
        ensure!(
            (aggregate_exchanges.is_empty() && data_sources.is_none())
                || (self.source == "public" && !super::calibrated::selected(&profile)),
            "独立行情需使用公开行情，固定指令不能更换来源"
        );
        let mut run = Research {
            market_sources: None,
            data_sources,
            aggregate_exchanges,
            signal_version: None,
            signal_source: None,
            exchange: String::new(),
            profile,
            revision: Some(self.revision),
            symbol: self.symbol,
            sample_seconds: self.sample_seconds,
            playback: None,
            runtime: self.runtime,
            evaluation_ms: self.evaluation_ms,
            source: self.source,
            research_settings: Default::default(),
            start: String::new(),
            end: String::new(),
            from: 0,
            until: 0,
            rolling_snapshot: false,
        };
        // An old launch form may still send a signal-market dropdown.
        // A saved price/volume selection has its own venues. The extra
        // clock must follow the execution account, never that stale field.
        let signal_source = if run
            .data_sources
            .as_ref()
            .is_some_and(|s| s.price.is_some() || s.custom_bars())
        {
            super::replay::SignalSource::Account
        } else {
            self.signal_source
        };
        if super::calibration::selected(&run.profile) {
            run.signal_source = Some(signal_source);
            super::calibration::online::bind(db, &a.workspace, &mut run)?;
        } else if signal_source != super::replay::SignalSource::Account {
            ensure!(
                run.source == "public" && signal_source != super::replay::SignalSource::Strategy,
                "请为公开行情选择指定交易所或跟随执行账户"
            );
            run.signal_source = Some(signal_source);
        }
        Ok(run)
    }
    pub(crate) async fn preview(self, db: &Store, a: &Access) -> Result<Value> {
        let run = self.resolve(db, a).await?;
        let (plan, sim) = run.execution()?;
        supported(&plan.strategy)?;
        let id = run.profile["id"].as_str().context("缺少策略编号")?;
        Ok(describe(&run, id, None, &plan.strategy, &sim, true))
    }
}

pub(crate) fn supported(s: &Strategy) -> Result<()> {
    ensure!(
        s.events.is_none() && s.references.is_empty(),
        "该策略依赖历史事件或额外行情，仅支持历史回放"
    );
    ensure!(
        !matches!(s.sizing, Sizing::Settled { .. } | Sizing::Historical { .. }),
        "该策略的凯利仓位需要已结算样本，请选择含样本的回测"
    );
    Ok(())
}

fn describe(
    run: &Research,
    id: &str,
    account: Option<&str>,
    s: &Strategy,
    sim: &Simulation,
    detail: bool,
) -> Value {
    let mut view = json!({"id":id,"account_id":account,"name":run.profile["name"],"profile_id":run.profile["id"],
        "direct":true,"status":"direct","source":run.source,"exchange":run.exchange,
        "symbol":run.symbol,"sample_seconds":run.sample_seconds,
        "timing":s.timing,"evaluation_ms":super::ticks::cadence(run,s),"start":"","end":"",
        "revision":run.revision,"strategy_fingerprint":super::report::strategy_fingerprint(&run.profile),"research_settings":run.research_settings,
        "result":{"capital":sim.capital,"leverage":s.leverage,"max_notional_usdt":s.risk.max_notional_usdt,
            "sizing":s.sizing,"position_mode":PositionMode::required(s.hedge).name(),"exchange_block":run.exchange_block(s)}});
    view["runtime"] = json!(run.execution_clock(s));
    view["result"]["signal_source"] = json!(run.signal_mode());
    view["result"]["data_sources"] = json!(run.data_sources);
    view["result"]["resolved_sources"] = run.source_summary();
    view["result"]["aggregate_exchanges"] = json!(run.aggregate_exchanges);
    if let Some(plan) = &run.market_sources {
        view["result"]["market_sources"] = json!(plan.label());
    }
    view["result"]["signal_exchange"] =
        if account.is_some() || run.signal_mode() != super::replay::SignalSource::Account {
            json!(run.signal_exchange())
        } else {
            Value::Null
        };
    if run.signal_version.is_some() {
        view["result"]["sizing"] = json!({"method":"layered","principal":run.profile["projection"]["allocation"]["principal"]});
        view["result"]["realtime"] = json!(true);
        view["result"]["venues"] = json!(["gate", "bitget", "okx", "binance"]);
    }
    if detail {
        view["profile"] = run.profile.clone();
        let r = &mut view["result"];
        r["simulation"] = json!(sim);
        r["indicators"] = json!(s.indicators);
        r["rules"] = json!(s.groups);
        r["exchange"] = json!(run.exchange);
        r["sample_seconds"] = json!(run.sample_seconds);
        r["symbol"] = json!(run.symbol);
    }
    view
}

pub(super) async fn freeze(
    db: &Store,
    a: &Access,
    variants: Vec<(Account, Research, Strategy, Simulation)>,
) -> Result<Vec<Prepared>> {
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    // Abandoned previews are disposable. A confirmed run keeps its snapshot
    // permanently, including after a stop, so its activity stays reproducible.
    sqlx::query("DELETE FROM desk_direct WHERE workspace=? AND created<unixepoch()-86400 AND NOT EXISTS (SELECT 1 FROM desk_tasks WHERE direct_id=desk_direct.id)")
        .bind(&a.workspace).execute(&mut *tx).await?;
    let mut out = Vec::with_capacity(variants.len());
    for (account, run, s, sim) in variants {
        let id = format!("direct-{}", uid());
        let view = describe(&run, &id, Some(&account.id), &s, &sim, false);
        let inserted=sqlx::query("INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
            SELECT ?,workspace,id,revision,?,? FROM desk_accounts WHERE workspace=? AND id=? AND revision=? AND retired=0")
            .bind(&id).bind(Json(&run)).bind(Json(&view)).bind(&a.workspace).bind(&account.id).bind(account.revision)
            .execute(&mut *tx).await?;
        ensure!(inserted.rows_affected() == 1, "账户已变化，请重新选择");
        out.push(Prepared {
            market_sources: run.market_sources.as_ref().map(|plan| plan.label()),
            account_id: account.id,
            revision: account.revision,
            exchange: account.exchange,
            job_id: id,
            status: "completed".into(),
        });
    }
    tx.commit().await?;
    Ok(out)
}

pub(super) async fn lookup(
    c: &mut SqliteConnection,
    a: &Access,
    target: &Start,
) -> Result<Research> {
    ensure!(target.follow, "直接运行只允许跟随新行情");
    let run:Json<Research>=sqlx::query_scalar("SELECT metadata FROM desk_direct WHERE workspace=? AND id=? AND account_id=? AND revision=?")
        .bind(&a.workspace).bind(&target.job_id).bind(&target.account_id).bind(target.revision)
        .fetch_optional(c).await?.context("策略快照与账户或版本不符，请重新核对")?;
    Ok(run.0)
}

pub(crate) async fn detail(db: &Store, a: &Access, id: &str) -> Result<Option<Value>> {
    let row: Option<(String, Json<Research>)> =
        sqlx::query_as("SELECT account_id,metadata FROM desk_direct WHERE workspace=? AND id=?")
            .bind(&a.workspace)
            .bind(id)
            .fetch_optional(&db.app)
            .await?;
    let Some((account, Json(run))) = row else {
        return Ok(None);
    };
    let (plan, sim) = run.execution()?;
    Ok(Some(describe(
        &run,
        id,
        Some(&account),
        &plan.strategy,
        &sim,
        true,
    )))
}
