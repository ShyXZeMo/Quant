//! Live commands are available only through the owner plugin's signed channel.
use super::{
    Context, Empty, Reply,
    confirmation::{authorize, enabled},
};
use crate::workbench::{
    accounts::{self, Account, Target},
    assignments::{self, Allocation, Prepare, Start},
    connected,
    consent::Review,
    direct::{self, Direct},
    paper::{self, Task},
    supervisor,
};
use anyhow::{Context as _, Result, ensure};

use futures_util::{StreamExt, stream};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Launch {
    strategy_id: String,
    /// 策略库版本。
    revision: u64,
    symbol: String,
    /// 本地模拟允许 sample 或 public，交易所只允许 public。
    source: String,
    /// 默认 account 跟随每个执行账户。也可选 gate、bitget、okx、binance 或逐笔数据源的 strategy。
    #[serde(default)]
    signal_source: crate::workbench::replay::SignalSource,
    /// 兼容旧版附加交易所列表。新配置使用 data_sources。
    #[serde(default)]
    aggregate_exchanges: Option<crate::exchange::venue::MarketGroup>,
    /// 独立选择信号价格、成交量、持仓量。custom 聚合所有所选市场，priority 按 exchanges 顺序取首个可用市场。不能与旧版附加列表并用。
    data_sources: Option<crate::market::sources::DataSources>,
    /// 基础 K 线。秒数不影响盘中成交推送频率。
    sample_seconds: u32,
    /// 旧客户端兼容字段。新任务使用 runtime.evaluation，两者不要同时传入。
    evaluation_ms: Option<u32>,
    /// 独立设置评估频率和模拟撮合。交易所账户只按真实回执结算。
    runtime: Option<crate::market::policy::Runtime>,
    /// 账户 ID、账户 revision 与各自参数。实盘务必明确填写 initial_usdt、leverage 及 max_notional_usdt。仅策略已明确选择等比且不设名义上限时，传 0 表示确认该模式。
    targets: Vec<Allocation>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Stop {
    task_id: String,
    generation: i64,
}

fn task_view(t: &Task) -> Value {
    json!({"task_id":t.id,"account_id":t.account_id,"source_id":t.job_id,"generation":t.generation,"state":t.state,"symbol":t.symbol,"follow":t.follow,"isolated":t.isolation.is_some(),"updated":t.touched})
}

pub(super) async fn status(ctx: &Context<'_>, _: Empty) -> Result<Value> {
    let runner = supervisor::status(ctx.db).await?;
    let accounts:Vec<_>=accounts::list(ctx.db,ctx.access()).await?.into_iter().map(|a|{
        let snapshot=a.snapshot.as_deref();
        json!({"account_id":a.id,"label":a.label,"exchange":a.exchange,"environment":a.environment,
            "revision":a.revision,"checked_at":snapshot.map(|s|&s["checked_at"]),"mode":snapshot.map(|s|&s["mode"])})
    }).collect();
    let rows = paper::listing(ctx.db, ctx.access()).await?;
    let runs:Vec<_>=stream::iter(rows.into_iter().take(50)).map(|entry|async move{
        let t=entry.task;
        let settings_review=if super::confirmation::bound(ctx) {
            t.settings_review(ctx.db, &ctx.access().workspace).await
        }else{None};
        let funding=if t.follow || t.remote {
            ctx.db.funding_status(ctx.access(),&format!("desk-{}",t.id)).await
                .unwrap_or_else(|_|json!({"unavailable":true}))
        }else{Value::Null};
        json!({"task_id":t.id,"account_id":t.account_id,"generation":t.generation,"symbol":t.symbol,
               "state":t.state,"source_id":t.job_id,"strategy_id":entry.strategy_id,"feed_state":t.feed_state,"isolated":t.isolation.is_some(),
               "updated":t.touched,"diagnostic":t.diagnostic(),"settings_review":settings_review,"recovery":entry.recovery,"funding":funding})
    }).buffered(4).collect().await;
    Ok(
        json!({"accounts":accounts,"tasks":runs,"runner_online":runner.online,"owner_confirmation":runner.owner_confirmation}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PaperAccount {
    exchange: String,
    label: String,
}
pub(super) async fn create(ctx: &Context<'_>, q: PaperAccount) -> Result<Value> {
    let a = accounts::save(
        ctx.db,
        ctx.access(),
        accounts::Edit {
            exchange: q.exchange.parse()?,
            environment: "paper".into(),
            label: q.label,
            credentials: None,
            id: None,
            revision: None,
        },
    )
    .await?;
    Ok(
        json!({"account_id":a.id,"revision":a.revision,"exchange":a.exchange,"environment":"paper","label":a.label}),
    )
}

pub(super) async fn paper(ctx: &Context<'_>, q: Launch) -> Result<Reply> {
    launch(ctx, q, "paper").await
}
pub(super) async fn demo(ctx: &Context<'_>, q: Launch) -> Result<Reply> {
    launch(ctx, q, "demo").await
}
pub(super) async fn live(ctx: &Context<'_>, q: Launch) -> Result<Reply> {
    launch(ctx, q, "live").await
}

fn label(account: &Account) -> String {
    // Never interpolate a display name into an approval as Markdown, a
    // control instruction or a line break. Show the stable identity as well.
    let label: String = account
        .label
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(36)
        .collect();
    format!("{} · {} · ID {}", account.exchange, label, account.id)
}

async fn launch(ctx: &Context<'_>, q: Launch, environment: &str) -> Result<Reply> {
    let live = environment == "live";
    let remote = environment != "paper";
    ensure!(!live || enabled(ctx), "请使用已绑定本人实盘权限的新版插件");
    ensure!(
        (1..=16).contains(&q.targets.len()),
        "每批指定 1 至 16 个账户"
    );
    ensure!(!remote || q.source == "public", "交易所账户只使用公开行情");
    let runner = supervisor::status(ctx.db).await?;
    ensure!(runner.online, "执行端离线或已禁用");
    ensure!(!live || runner.owner_confirmation, "当前执行端不允许实盘");
    let direct = Direct {
        strategy_id: q.strategy_id.clone(),
        revision: q.revision,
        symbol: q.symbol.clone(),
        sample_seconds: q.sample_seconds,
        runtime: q.runtime,
        evaluation_ms: q.evaluation_ms,
        source: q.source,
        signal_source: q.signal_source,
        data_sources: q.data_sources.clone(),
        aggregate_exchanges: q.aggregate_exchanges,
    };
    let run = direct.clone().resolve(ctx.db, ctx.access()).await?;
    let (plan, sim) = run.execution()?;
    direct::supported(&plan.strategy)?;
    if remote && let Some(reason) = run.exchange_block(&plan.strategy) {
        anyhow::bail!("{reason}")
    }
    let mut unique = HashSet::new();
    let mut lines = Vec::new();
    let mut con = ctx.db.app.acquire().await?;
    for t in &q.targets {
        ensure!(unique.insert(&t.account_id), "账户不能重复");
        let a = Account::find(&mut con, ctx.access(), &t.account_id).await?;
        ensure!(
            a.environment == environment && a.revision == t.revision,
            "账户环境或版本不匹配，请重新查看账户列表"
        );
        ensure!(
            !live
                || t.initial_usdt.is_some()
                    && t.leverage.is_some()
                    && t.max_notional_usdt.is_some(),
            "实盘请逐户明确分配资金、杠杆和名义金额上限"
        );
        let mut variant = run.clone();
        variant.bind_exchange(a.exchange.clone())?;
        t.apply(&mut variant, &plan.strategy, &sim);
        let (p, s) = variant.execution()?;
        if live {
            let fixed = t
                .fixed_notional_usdt
                .map(|n| format!("，每笔固定 {n} USDT"))
                .unwrap_or_default();
            let margin = if a.exchange == "bitget" || variant.profile.get("margin_mode").is_some() {
                let target = crate::exchange::private::MarginMode::from_profile(&variant.profile)?;
                format!("，{}，账户设置不匹配时需在网页确认修改", target.label())
            } else {
                String::new()
            };
            let mut signals = if variant.signal_source.is_some() || variant.signal_version.is_some()
            {
                format!("，信号行情 {}", variant.signal_exchange())
            } else {
                String::new()
            };
            if variant.data_sources.is_some() {
                let s = variant.selected()?;
                use crate::market::sources::Resolved;
                signals.push_str(&format!(
                    "，信号价格 {}，成交量 {}，持仓量来源 {}",
                    Resolved::channel_label(&s.price, &s.priority.price),
                    Resolved::channel_label(&s.volume, &s.priority.volume),
                    Resolved::channel_label(&s.open_interest, &s.priority.open_interest)
                ));
            } else if !variant.aggregate_exchanges.is_empty() {
                signals.push_str(&format!("，持仓量聚合 {}", variant.market_label()));
            }
            let ceiling = match p.strategy.risk.max_notional_usdt {
                Some(cap) => format!("名义上限 {cap} USDT"),
                None if t.max_notional_usdt == Some(0.)
                    && variant.profile["projection"]["allocation"]["principal"]["notional"]
                        == "none" =>
                {
                    "按基准本金等比例，不设策略名义上限".to_owned()
                }
                None => anyhow::bail!("实盘需要上限"),
            };
            lines.push(format!(
                "{}\n分配 {} USDT，{} 倍杠杆，{ceiling}{fixed}{margin}{signals}",
                label(&a),
                s.capital,
                p.strategy.leverage,
            ));
        }
    }
    drop(con);
    if live {
        let mode = if plan.strategy.hedge {
            "双向"
        } else {
            "单向"
        };
        if let Some(challenge)=authorize(ctx,format!("启动主网实盘，将使用真实资金自动下单\n策略 {} · 版本 {} · {} · {} · {} 秒采样\n{}\n仅本次指令有效。",
            q.strategy_id,q.revision,q.symbol,mode,q.sample_seconds,lines.join("\n"))).await? {return Ok(Reply::Challenge(challenge))}
    }
    if remote {
        for t in &q.targets {
            ctx.grant.current(ctx.db).await?;
            connected::verify(
                ctx.db,
                ctx.access(),
                &Target {
                    id: t.account_id.clone(),
                    revision: t.revision,
                },
            )
            .await
            .map_err(|_| anyhow::anyhow!("交易所账户核验失败，未启动。请检查工作台上的账户状态"))?;
        }
    }
    let prepared = assignments::prepare(
        ctx.db,
        ctx.access(),
        Prepare {
            review_position_changes: false,
            job_id: None,
            direct: Some(direct),
            targets: q.targets,
        },
    )
    .await?;
    let mut targets: Vec<_> = prepared
        .into_iter()
        .map(|row| Start {
            position_change: None,
            account_id: Some(row.account_id),
            job_id: row.job_id,
            revision: Some(row.revision),
            follow: true,
            confirmation: None,
        })
        .collect();
    // A fresh local session nonce binds the reviewed snapshot to this call.
    // It is never sent to either the model or the browser.
    let review = if remote {
        let nonce = accounts::uid();
        let inspection = Review::inspect(ctx.db, ctx.access(), &nonce, &targets).await?;
        ensure!(
            inspection.settings_changes.is_empty(),
            "本次运行需要修改交易所设置。请在网页核对变更后启动，未更改账户"
        );
        Some(Review::from_request(
            &nonce,
            &inspection.review_id,
            ctx.access(),
            &targets,
        )?)
    } else {
        None
    };
    if remote && !live {
        for t in &mut targets {
            t.confirmation = Some(connected::confirmation(
                live,
                t.account_id.as_deref().context("缺少账户")?,
                &t.job_id,
            ));
        }
    }
    ctx.grant.current(ctx.db).await?;
    ensure!(
        ctx.request.is_none_or(|r| !r.client.ct.is_cancelled()),
        "本次请求已取消"
    );
    let tasks = assignments::launch_reviewed(ctx.db, ctx.access(), targets, review).await?;
    Ok(Reply::Complete(
        json!({"environment":environment,"strategy_id":q.strategy_id,"revision":q.revision,"tasks":tasks.iter().map(task_view).collect::<Vec<_>>()}),
    ))
}

pub(super) async fn paper_stop(ctx: &Context<'_>, q: Stop) -> Result<Reply> {
    stop(ctx, q, "paper").await
}
pub(super) async fn demo_stop(ctx: &Context<'_>, q: Stop) -> Result<Reply> {
    stop(ctx, q, "demo").await
}
pub(super) async fn live_stop(ctx: &Context<'_>, q: Stop) -> Result<Reply> {
    stop(ctx, q, "live").await
}
async fn stop(ctx: &Context<'_>, q: Stop, environment: &str) -> Result<Reply> {
    let t = paper::list(ctx.db, ctx.access())
        .await?
        .into_iter()
        .find(|t| {
            t.id == q.task_id
                && t.generation == q.generation
                && matches!(t.state.as_str(), "running" | "starting")
        })
        .context("任务不在运行或代次已变更")?;
    let a = Account::find(
        &mut *ctx.db.app.acquire().await?,
        ctx.access(),
        &t.account_id,
    )
    .await?;
    ensure!(a.environment == environment, "停止操作与任务环境不匹配");
    if environment == "live" {
        let strategy = if t.direct {
            direct::detail(ctx.db, ctx.access(), &t.job_id)
                .await?
                .context("策略快照不可用")?["profile_id"]
                .clone()
        } else {
            super::research::run(ctx, &t.job_id).await?.profile["id"].clone()
        };
        if let Some(challenge)=authorize(ctx,format!("停止主网实盘策略 {} · {}\n{}\n任务 {} · 第 {} 代\n停止执行并进入待对账。不会自动平仓或撤销已有委托。",strategy,t.symbol,label(&a),t.id,t.generation)).await? {return Ok(Reply::Challenge(challenge))}
    }
    ctx.grant.current(ctx.db).await?;
    ensure!(
        ctx.request.is_none_or(|r| !r.client.ct.is_cancelled()),
        "本次请求已取消"
    );
    let stopped = assignments::stop(
        ctx.db,
        ctx.access(),
        assignments::Stop {
            task_id: Some(t.id),
            generation: Some(t.generation),
            job_id: Some(t.job_id),
            follow: t.follow,
        },
    )
    .await?;
    Ok(Reply::Complete(task_view(&stopped)))
}
