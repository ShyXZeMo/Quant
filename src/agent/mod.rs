//! External clients only translate requests. Rust resolves permissions,
//! validates the original domain objects and operates on the native queue.
mod catalog;
mod confirmation;
pub(crate) mod device;
mod execution;
mod market;
pub(crate) mod remote;
mod reports;
mod research;
#[cfg(test)]
mod tests;

use crate::{storage::Store, workspace::Access};
use anyhow::{Result, ensure};
use device::{Grant, Scope};
use rmcp::model::{Tool, ToolAnnotations};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Debug)]
enum Reply {
    Complete(Value),
    Challenge(Value),
}

impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        Self::Complete(value)
    }
}

struct Context<'a> {
    db: &'a Store,
    grant: &'a Grant,
    request: Option<&'a confirmation::Interaction<'a>>,
}
impl Context<'_> {
    fn access(&self) -> &Access {
        &self.grant.access
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn tool<T: JsonSchema>(
    name: &'static str,
    description: &'static str,
    scope: Scope,
    destructive: bool,
    remote: bool,
) -> Tool {
    let schema = SchemaSettings::draft2020_12()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>();
    let mut schema = schema
        .to_value()
        .as_object()
        .cloned()
        .expect("typed tool object");
    schema.remove("$schema");
    schema.remove("title");
    Tool::new(name, description, schema).with_annotations(
        ToolAnnotations::new()
            .read_only(scope == Scope::Read)
            .destructive(destructive)
            .open_world(remote),
    )
}

// The same declaration builds the discoverable schema, validates inputs and
// selects the permission. There is no generic command, SQL, path or URL tool.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Audience {
    Local,
    Owner,
    Shared,
}

macro_rules! registry {
    ($($name:literal,$kind:ty,$scope:ident,$audience:ident,$destructive:literal,$remote:literal,$handler:path,$desc:literal;)+) => {
        static TOOLS:LazyLock<Vec<Tool>>=LazyLock::new(||vec![$(
            tool::<$kind>($name,$desc,Scope::$scope,$destructive,$remote)
        ),+]);
        fn policy(name:&str)->Option<(Scope,Audience)>{
            match name {
                $($name=>Some((Scope::$scope,Audience::$audience)),)+
                _=>None
            }
        }
        async fn dispatch(ctx:&Context<'_>,name:&str,input:Value)->Result<Reply>{
            let (scope,_) = policy(name).ok_or_else(||anyhow::anyhow!("未知工作台操作"))?;
            let subject=subject(&input);
            let seq=ctx.grant.begin(ctx.db,name,&subject,scope).await?;
            let result:Result<Reply>=async {
                ensure!(input.is_object() && serde_json::to_vec(&input)?.len()<=262144,"工具参数必须是 256 KiB 以内的对象");
                match name {
                    $($name=>$handler(ctx,parse::<$kind>(input)?).await.map(Into::into),)+
                    _=>unreachable!()
                }
            }.await;
            // A logging error after a committed operation must not tell the
            // client to repeat it. The "started" record remains for review.
            let status=match &result { Ok(Reply::Challenge(_))=>"prompt", Ok(Reply::Complete(_))=>"ok", Err(_)=>"failed" };
            if ctx.grant.finish(ctx.db,seq,status).await.is_err() {
                eprintln!("AI 操作日志状态未更新");
            }
            result
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    serde_path_to_error::deserialize(v)
        .map_err(|e| anyhow::anyhow!("参数格式不正确，字段 {}，{}", e.path(), e.inner()))
}

fn subject(input: &Value) -> String {
    if let Some(ids) = input["strategy_ids"].as_array() {
        return ids
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| id.len() <= 48 && crate::domain::valid_id(id))
            .take(32)
            .collect::<Vec<_>>()
            .join(" · ");
    }
    ["target_id", "strategy_id", "job_id", "task_id", "id"]
        .into_iter()
        .filter_map(|k| input[k].as_str())
        .chain(
            input["variants"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["strategy_id"].as_str()),
        )
        .filter(|v| crate::domain::valid_id(v))
        .take(3)
        .collect::<Vec<_>>()
        .join(" · ")
}

async fn status(ctx: &Context<'_>, _: Empty) -> Result<Value> {
    let direct = confirmation::bound(ctx);
    let mut response = ctx.grant.remote.info(ctx.grant, direct);
    if ctx.grant.scope == Scope::Confirm {
        let runner = crate::workbench::supervisor::status(ctx.db).await?;
        response["runner_online"] = json!(runner.online);
        response["owner_confirmation"] = json!(runner.owner_confirmation);
        response["live_access"] = json!(if !confirmation::deployment_allows_live() {
            "plugin_disabled"
        } else {
            runner.live_access(ctx.grant.access.can_write())
        });
        response["live_trading"] =
            json!(confirmation::enabled(ctx) && runner.online && runner.owner_confirmation);
    }
    Ok(response)
}

registry! {
    "workspace_status",Empty,Read,Shared,false,false,status,"查看当前部署、账号、工作区和权限。";
    "strategy_list",catalog::Search,Read,Shared,false,false,catalog::list,"列出可选策略及当前版本 revision，可按 D2、ETH 等筛选。";
    "strategy_get",catalog::Read,Read,Shared,false,false,catalog::get,"读取已保存的策略，支持历史 revision 和 JSON Pointer。as_source=true 返回可编译的 QXS 源码与参数。";
    "strategy_versions",Empty,Read,Shared,false,false,catalog::versions,"最近 30 个策略库版本，可按 revision 找回历史配置。";
    "strategy_check",catalog::Draft,Read,Shared,false,false,catalog::check,"只读编译 QXS source、parameters 或 JSON changes。支持精细分仓和按本金等比，返回实际杠杆、仓位、指纹及预热期。";
    "strategy_save",catalog::Draft,Research,Owner,true,false,catalog::save,"保存 QXS source、parameters 或 JSON changes。target_id 另存或显式更新同一 ID。保留版本，不启动执行。";
    "strategy_delete",catalog::Delete,Research,Owner,true,false,catalog::delete,"用户明确要求时按精确 ID 批量删除非默认策略，任一冲突则整批取消。保留历史、回测和账本，返回可恢复的 source_revision。";
    "indicator_list",catalog::Search,Read,Shared,false,false,catalog::indicators,"查询共享指标库公式。每个因子策略自带的 indicator_library 由 strategy_get 读取。";
    "indicator_save",catalog::Indicator,Research,Owner,true,false,catalog::save_indicator,"校验并保存共享指标，pane 为 price 或 separate。不会覆盖因子策略内部的独立公式。";
    "market_archives",market::Archives,Read,Shared,false,false,market::archives,"列出工作区可用归档、合约、采样周期和覆盖时间。";
    "market_candles",market::Candles,Read,Shared,false,true,market::candles,"读取指定交易所、示例或归档的已收盘 OHLCV。时间戳为 UTC 收盘秒，检查 complete 判断缺口。";
    "backtest_submit",research::Batch,Research,Owner,false,true,research::submit,"按相同时间边界提交多策略后台回测。variants 可直接带 QXS source 和 parameters，无需先保存。不启动交易。";
    "backtest_results",reports::Results,Read,Shared,false,false,reports::results,"批量查询回测进度、收益、回撤、手续费、逐笔覆盖和估算标识。比较前核对行情和评估设置。未提供 ID 则查最近记录。";
    "backtest_detail",reports::Detail,Read,Shared,false,false,reports::detail,"查任务的冻结配置、汇总、信号证据、成交、逐日盈亏或币安 1 分钟日档逐次入场独立核算。返回 before 为 0 表示到头。";
    "backtest_cancel",research::Id,Research,Owner,true,false,research::cancel,"取消指定排队或运行中的回测，不删除历史，不停止交易策略。";
    "follow_list",Empty,Read,Shared,false,false,research::follows,"查询后台自动回测与增量更新状态。";
    "follow_control",research::Control,Research,Owner,true,true,research::change,"暂停、续跑一个自动回测，或将当前进度保存为独立报告。";
    "execution_status",Empty,Read,Owner,false,false,execution::status,"查账户、平台、环境、版本、核验状态、运行策略、资金费待核对期数及脱敏的停止原因与核对建议。Gate 设置失败时可查步骤、HTTP 状态和已识别的错误标签。已绑定的本人插件还可查看设置失败时的复核目标与修改前参数，不代表当前状态。不返回交易凭据或余额。";
    "paper_account_create",execution::PaperAccount,Research,Owner,false,false,execution::create,"添加一个不含交易所凭据的本地模拟账户。";
    "demo_start",execution::Launch,Research,Local,false,true,execution::demo,"使用已绑定的交易所 demo 模拟账户运行策略，不能用于主网或本地模拟。";
    "demo_stop",execution::Stop,Research,Local,true,false,execution::demo_stop,"停止指定的交易所 demo 模拟任务，转入待对账。";
    "paper_start",execution::Launch,Research,Owner,false,true,execution::paper,"按账户启动本地模拟策略。仅允许 paper 账户，绝不会转成交易所任务。";
    "paper_stop",execution::Stop,Research,Owner,true,false,execution::paper_stop,"按任务 ID 和代次停止本地模拟。";
    "live_start",execution::Launch,Confirm,Owner,true,true,execution::live,"仅在用户明确要求实盘时调用。按指定实盘账户、策略、资金、杠杆和名义上限核验，使用已获实盘权限的插件直接启动，不再弹窗。";
    "live_stop",execution::Stop,Confirm,Owner,true,false,execution::live_stop,"直接停止指定实盘任务，转入待对账，不会自动平仓。";
}
