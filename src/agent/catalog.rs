//! Edit the same profiles the workbench can validate and persist. Paths are
//! confined to a single profile, never the catalog, workspace or filesystem.
use super::Context;
use crate::{
    domain::{fingerprint, valid_id},
    workbench::{
        catalog::{Catalog, Group, LibraryUpdate},
        profile,
        replay::Settings,
    },
};
use anyhow::{Context as _, Result, ensure};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    /// 策略 ID、名称或合约的子串，忽略英文大小写。
    filter: Option<String>,
    #[serde(default)]
    offset: usize,
}

pub(super) fn symbol(p: &Value) -> &str {
    p["projection"]["context"]["contract"]
        .as_str()
        .or_else(|| p["rules"]["contract"].as_str())
        .or_else(|| p["execution_modules"]["context"]["contract"].as_str())
        .unwrap_or("ETH_USDT")
}
const LINKED_MODE: &str = "/execution_modules/context/hedge";
const LINKED_SHARE: &str = "/execution_modules/context/long_pct";

fn linked_mode(p: &Value) -> Option<bool> {
    let context = p.pointer("/execution_modules/context")?;
    Some(
        context["hedge"]
            .as_bool()
            .unwrap_or_else(|| context["long_pct"].is_number()),
    )
}

fn brief(p: &Value) -> Value {
    let rules = &p["rules"];
    let kind = if crate::workbench::calibrated::selected(p) {
        "calibrated_replay"
    } else if crate::workbench::calibration::selected(p) {
        "layered"
    } else if p["execution_modules"].is_object() {
        "staged"
    } else if rules.is_object() {
        "factor"
    } else {
        "score"
    };
    let hedge = if kind == "staged" {
        linked_mode(p)
    } else {
        rules["hedge"].as_bool()
    };
    json!({"id":p["id"],"name":p["name"],"data_sources":p.get("data_sources"),"backfill_exchanges":p.get("backfill_exchanges"),"aggregate_exchanges":p.get("aggregate_exchanges"),"kind":kind,"symbol":symbol(p),"minutes":rules["minutes"],"hedge":hedge})
}
pub(super) async fn list(ctx: &Context<'_>, q: Search) -> Result<Value> {
    let c = Catalog::load(ctx.db, ctx.access(), None).await?;
    let query = q.filter.unwrap_or_default().to_lowercase();
    let mut rows = Vec::new();
    let aliases = c.equivalents();
    let status = crate::workbench::calibration::status(ctx.db, &ctx.access().workspace, &c);
    for p in c
        .factor_profiles
        .iter()
        .chain(&c.managed_profiles)
        .chain(&c.profiles)
    {
        if p["id"] == "baseline"
            || (query.is_empty() && p["id"].as_str().is_some_and(|id| aliases.contains_key(id)))
            || p["a1_full"].is_object()
            || (p["execution_modules"].is_object() && p["execution_modules"]["context"].is_null())
        {
            continue;
        }
        if ["id", "name"].iter().any(|key| {
            p[key]
                .as_str()
                .is_some_and(|v| v.to_lowercase().contains(&query))
        }) || symbol(p).to_lowercase().contains(&query)
        {
            let mut row = brief(p);
            if let Some(m) = p.pointer("/projection/context") {
                let s = &status[p["id"].as_str().unwrap_or("")];
                row["venue"] = m["venue"].clone();
                row["sample_seconds"] = m["interval"].clone();
                row["realtime"] = json!(s["realtime"] == true);
                if let Some(reason) = s.get("realtime_block") {
                    row["realtime_block"] = reason.clone();
                }
            }
            rows.push(row);
        }
    }
    Ok(
        json!({"revision":c.revision,"active":c.active["id"],"total":rows.len(),"offset":q.offset,
        "equivalent_profiles":aliases,"strategies":rows.into_iter().skip(q.offset).take(40).collect::<Vec<_>>()}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Read {
    pub strategy_id: String,
    /// 省略读取最新版，0 表示内置模板。
    pub revision: Option<u64>,
    /// 可选，读取当前工作区中该策略某次可见回测的实际快照。revision 只用于固定源码导出的因子库。
    source_job_id: Option<String>,
    /// 可只读取一部分，例如 /rules/risk 或 /execution_modules。
    path: Option<String>,
    /// 返回这版实际可编译的 QXS 源码，和 path 互斥。长源码按 next_offset 分页。
    #[serde(default)]
    as_source: bool,
    /// 源码字符偏移，续读时使用同一 revision 和返回的 next_offset。
    #[serde(default)]
    source_offset: usize,
}

pub(super) async fn get(ctx: &Context<'_>, q: Read) -> Result<Value> {
    let c = Catalog::load(ctx.db, ctx.access(), q.revision).await?;
    let snapshot = snapshot(ctx, &q.strategy_id, q.source_job_id.as_deref()).await?;
    let p = snapshot
        .as_ref()
        .map(|r| &r.profile)
        .or_else(|| c.find(&q.strategy_id))
        .context("当前版本没有该策略")?;
    if q.as_source {
        ensure!(q.path.is_none(), "读取源码不能同时指定 path");
        ensure!(
            q.source_offset == 0 || q.revision.is_some(),
            "续读源码请固定 revision"
        );
        let code = c.script_for(p)?;
        let total = code.chars().count();
        ensure!(q.source_offset < total, "源码偏移超过末尾");
        let next = (q.source_offset + 12000).min(total);
        let source = code
            .chars()
            .skip(q.source_offset)
            .take(next - q.source_offset)
            .collect::<String>();
        let compiled =
            crate::strategy::script::compile(&code, &c.indicator_catalog, &Default::default())?;
        return Ok(
            json!({"strategy_id":q.strategy_id,"revision":c.revision,"fingerprint":fingerprint(p)?,
            "source_job_id":q.source_job_id,"job_revision":snapshot.as_ref().and_then(|r|r.revision),"language":"qxs 1","source":source,"source_offset":q.source_offset,"total_chars":total,
            "next_offset":(next<total).then_some(next),"source_fingerprint":fingerprint(&code)?,
            "inputs":compiled.inputs,"inspection":compiled.inspection,"strategy":brief(p)}),
        );
    }
    ensure!(q.source_offset == 0, "source_offset 需要 as_source");
    let path = q.path.unwrap_or_default();
    let margin = crate::exchange::private::MarginMode::from_profile(p)?;
    let fallback = json!(margin.code());
    let markets;
    let source_default = json!({});
    let content = if path == "/backfill_exchanges" {
        &p["backfill_exchanges"]
    } else if path == "/data_sources" {
        p.get("data_sources").unwrap_or(&source_default)
    } else if path == "/aggregate_exchanges" {
        markets = json!(crate::workbench::profile::interest_markets(p, None)?);
        &markets
    } else if path == "/bitget_margin_mode" {
        &fallback
    } else {
        p.pointer(&path).context("指定的策略字段不存在")?
    };
    ensure!(
        serde_json::to_vec(content)?.len() <= 64000,
        "配置较大，请通过 path 分段读取"
    );
    Ok(
        json!({"revision":c.revision,"strategy_id":q.strategy_id,"fingerprint":fingerprint(p)?,
        "source_job_id":q.source_job_id,"job_revision":snapshot.as_ref().and_then(|r|r.revision),"path":path,"profile":content,"bitget_margin_mode":margin.code()}),
    )
}

pub(super) async fn versions(ctx: &Context<'_>, _: super::Empty) -> Result<Value> {
    let rows:Vec<(i64,String,i64)>=sqlx::query_as("SELECT revision,changed,created FROM desk_versions WHERE workspace=? ORDER BY revision DESC LIMIT 30")
        .bind(&ctx.access().workspace).fetch_all(&ctx.db.app).await?;
    let versions:Vec<_>=rows.into_iter().map(|(revision,changed,created)|json!({"revision":revision,"changed":changed,"created":created})).collect();
    Ok(json!({"versions":versions,"factory_revision":0}))
}

// These optional modules can be introduced or removed via a single edit.
// No generic path creation: recipients still compile the whole draft before
// checking, saving, or scheduling it.
fn optional_module(path: &str) -> bool {
    matches!(
        path,
        "/rules/scores"
            | "/rules/scores/direction"
            | "/rules/scores/regime"
            | "/rules/scores/atr"
            | "/rules/confirm_samples"
            | "/rules/allocation"
            | "/rules/reductions"
            | "/rules/sizing"
            | "/rules/percentage_budget"
            | "/rules/events"
            | "/rules/execution"
            | "/rules/execution/lots"
            | "/rules/execution/confirmation"
            | "/rules/execution/setup"
            | "/rules/execution/wick_cooldown_bars"
            | "/rules/risk/max_notional_usdt"
            | "/rules/risk/long_share_pct"
            | "/rules/risk/take_long"
            | "/rules/risk/take_short"
            | "/rules/risk/take_roe_pct"
            | "/rules/risk/breakeven_pct"
            | "/rules/risk/trailing_points_pct"
            | "/rules/risk/max_holding_secs"
            | "/rules/risk/daily_loss_pct"
            | "/rules/risk/loss_limit"
            | "/rules/risk/cooldown_secs"
            | "/rules/risk/exit_on_opposite"
            | "/projection"
            | "/projection/context"
            | "/projection/reference"
            | "/projection/training_rules"
            | "/projection/extension"
            | "/projection/entry_rules"
            | "/projection/pullback_rules"
            | "/projection/allocation"
            | "/projection/allocation/principal"
            | "/projection/allocation/deep_pullback"
            | "/projection/risk"
            | "/projection/protection"
            | "/projection/costs"
            | "/projection/auto_update"
            | "/execution_modules"
            | "/execution_modules/allocation/deep_pullback"
            | "/execution_modules/allocation/principal"
            | "/execution_modules/sizing"
            | LINKED_MODE
            | LINKED_SHARE
            | "/components"
            | "/components/screen"
            | "/components/screen/direction"
            | "/components/screen/basis"
            | "/components/screen/reference"
            | "/components/screen/rules"
            | "/components/confirmation"
            | "/components/price"
            | "/components/recovery"
            | "/components/ladder"
            | "/components/protection"
            | "/components/sizing"
            | "/components/memory"
            | "/performance_risk"
    )
}

fn update_module(p: &mut Value, path: &str, value: &Value) -> Result<()> {
    let (parent, key) = path.rsplit_once('/').context("无效的模块路径")?;
    if value.is_null() {
        if let Some(row) = p.pointer_mut(parent).and_then(Value::as_object_mut) {
            row.remove(key);
        }
        for pointer in [
            "/rules/scores",
            "/rules/execution",
            "/components/screen",
            "/components",
        ] {
            if p.pointer(pointer)
                .and_then(Value::as_object)
                .is_some_and(|v| v.is_empty())
            {
                let (owner, k) = pointer.rsplit_once('/').unwrap();
                if let Some(d) = p.pointer_mut(owner).and_then(Value::as_object_mut) {
                    d.remove(k);
                }
            }
        }
        return Ok(());
    }
    let mut node = p;
    for key in path.split('/').skip(1) {
        node = node
            .as_object_mut()
            .context("模块父级必须是对象")?
            .entry(key)
            .or_insert_with(|| json!({}));
    }
    *node = value.clone();
    Ok(())
}

pub(super) type Changes = BTreeMap<String, Value>;

pub(super) async fn snapshot(
    ctx: &Context<'_>,
    id: &str,
    job: Option<&str>,
) -> Result<Option<crate::workbench::replay::Research>> {
    let Some(job) = job else { return Ok(None) };
    let run = super::research::run(ctx, job).await?;
    ensure!(run.profile["id"] == id, "回测与所选策略不一致");
    Ok(Some(run))
}

/// The editor, agent and backtest all compile against the selected factor library.
/// In source mode never merge JSON changes into a different, already compiled plan.
pub(super) fn build(
    catalog: &Catalog,
    id: &str,
    code: Option<&str>,
    snapshot: Option<&Value>,
    parameters: &crate::strategy::script::Parameters,
    changes: &Changes,
) -> Result<(Value, Value)> {
    ensure!(
        code.is_none() || snapshot.is_none(),
        "完整源码和回测快照不能同时使用"
    );
    let base = || {
        snapshot
            .or_else(|| catalog.find(id))
            .context("未找到模板策略")
    };
    if code.is_none() && parameters.is_empty() {
        let base = base()?;
        return Ok((edit(base, changes)?, Value::Null));
    }
    ensure!(changes.is_empty(), "QXS 源码或输入参数不能同时使用 changes");
    let generated;
    let source = if let Some(source) = code {
        source
    } else {
        generated = catalog.script_for(base()?)?;
        &generated
    };
    let result = crate::strategy::script::compile(source, &catalog.indicator_catalog, parameters)?
        .editable(source)?;
    ensure!(
        result.profile["id"] == id,
        "源码的 strategy ID 必须和 strategy_id 一致，另存使用 target_id"
    );
    let summary = json!({"language":"qxs 1","inputs":result.inputs,"inspection":result.inspection});
    Ok((result.profile, summary))
}
pub(super) fn edit(base: &Value, changes: &Changes) -> Result<Value> {
    ensure!(changes.len() <= 64, "一次最多调整 64 个字段");
    let mut p = base.clone();
    for (path, value) in changes {
        ensure!(
            path.starts_with('/')
                && path.len() <= 256
                && !matches!(path.as_str(), "/id" | "/name" | "/rules/format"),
            "请用策略字段的 JSON Pointer 路径，ID 与名称通过另存参数设置"
        );
        for (pos, _) in path.match_indices('/').skip(1) {
            ensure!(
                !changes.contains_key(&path[..pos]),
                "不能同时覆盖父字段及其子字段"
            );
        }
        if path == "/backfill_exchanges" {
            if value.is_null() {
                p.as_object_mut()
                    .context("策略格式无效")?
                    .remove("backfill_exchanges");
            } else {
                p["backfill_exchanges"] = value.clone();
                crate::market::sources::Backfill::from_profile(&p)?;
            }
            continue;
        }
        if path == "/data_sources" {
            ensure!(
                !changes.contains_key("/aggregate_exchanges"),
                "不能同时修改新旧行情来源"
            );
            let obj = p.as_object_mut().context("策略格式无效")?;
            obj.remove("aggregate_exchanges");
            let spec: crate::market::sources::DataSources = serde_json::from_value(value.clone())?;
            spec.validate()?;
            if spec == Default::default() {
                obj.remove("data_sources");
            } else {
                obj.insert("data_sources".into(), json!(spec));
            }
            continue;
        }
        if path == "/aggregate_exchanges" {
            ensure!(
                p.get("data_sources").is_none(),
                "请通过 /data_sources 修改独立行情配置"
            );
            p["aggregate_exchanges"] = value.clone();
            let group = crate::workbench::profile::interest_markets(&p, None)?;
            if group.is_empty() {
                p.as_object_mut()
                    .context("策略格式无效")?
                    .remove("aggregate_exchanges");
            } else {
                p["aggregate_exchanges"] = json!(group);
            }
            continue;
        }
        if path == "/margin_mode" {
            p.as_object_mut()
                .context("策略格式无效")?
                .remove("bitget_margin_mode");
            p["margin_mode"] = value.clone();
            crate::exchange::private::MarginMode::from_profile(&p)?;
            continue;
        }
        if path == "/bitget_margin_mode" {
            p["bitget_margin_mode"] = value.clone();
            crate::exchange::private::MarginMode::from_profile(&p)?;
            continue;
        }
        if base["rules"].is_object() && optional_module(path) {
            update_module(&mut p, path, value)?;
            continue;
        }
        let field = p
            .pointer_mut(path)
            .with_context(|| format!("策略字段不存在 {path}"))?;
        *field = value.clone();
    }
    // The linked executor owns position mode. Mirror a single requested change
    // in the factor settings so detaching it later preserves the chosen mode.
    if p["rules"].is_object() && p["execution_modules"]["context"].is_object() {
        let edited = [LINKED_MODE, LINKED_SHARE, "/execution_modules"]
            .iter()
            .any(|key| changes.contains_key(*key));
        if let Some(mode) = changes.get("/rules/hedge") {
            ensure!(mode.is_boolean(), "持仓模式必须是布尔值");
            if !edited {
                update_module(&mut p, LINKED_MODE, mode)?;
            }
            ensure!(
                linked_mode(&p) == mode.as_bool(),
                "持仓方式与联动分仓冲突，请同步调整"
            );
        } else if edited {
            p["rules"]["hedge"] = json!(linked_mode(&p));
        }
    }
    ensure!(serde_json::to_vec(&p)?.len() <= 262144, "策略超过 256 KiB");
    Ok(p)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    /// 给出源码时必须等于源码 strategy ID，支持从零编写。
    pub strategy_id: String,
    /// 当前策略库的 revision。旧版本不能覆盖新修改。
    revision: u64,
    /// 可选，以历史版本为模板恢复单条策略，其他策略保持不变。
    source_revision: Option<u64>,
    /// 以该策略一次可见回测的冻结配置为模板，不将回测专用覆盖项写入策略。
    source_job_id: Option<String>,
    /// 完整 QXS 1 源码。与 changes、source_revision、source_job_id 互斥。
    source: Option<String>,
    /// 覆盖 input 声明的数值或布尔值。省略 source 时使用已存版本的源码。
    #[serde(default)]
    parameters: crate::strategy::script::Parameters,
    /// 可选，用与本次参数完全相同的 strategy_check 结果核对编译后的策略指纹。
    expected_fingerprint: Option<String>,
    /// 要保存的新 ID，省略时只可校验。更新原 ID 还需显式指定 replace。
    target_id: Option<String>,
    name: Option<String>,
    /// 策略字段的 JSON Pointer。可增删 /rules/scores/direction、/rules/allocation、/rules/reductions、/components 等可选模块，传 null 移除。/rules/hedge 为 true 时多空共用剩余额度，联动分仓设固定比例可选 /execution_modules/context/long_pct。/margin_mode 为 isolated 或 crossed。变更交易所设置须在网页确认。
    #[serde(default)]
    changes: Changes,
    #[serde(default)]
    replace: bool,
}

async fn draft(ctx: &Context<'_>, q: Draft, save: bool) -> Result<Value> {
    let mut c = Catalog::load(ctx.db, ctx.access(), None).await?;
    ensure!(
        c.revision == q.revision,
        "策略库版本已更新，请重新读取后调整"
    );
    let source = if let Some(v) = q.source_revision {
        Some(Catalog::load(ctx.db, ctx.access(), Some(v)).await?)
    } else {
        None
    };
    ensure!(
        (q.source.is_none() && q.source_job_id.is_none()) || source.is_none(),
        "完整源码或回测快照不使用 source_revision"
    );
    let snapshot = snapshot(ctx, &q.strategy_id, q.source_job_id.as_deref()).await?;
    let (mut p, compiled) = build(
        source.as_ref().unwrap_or(&c),
        &q.strategy_id,
        q.source.as_deref(),
        snapshot.as_ref().map(|r| &r.profile),
        &q.parameters,
        &q.changes,
    )?;
    p = c.editable(p)?;
    let id = q.target_id.as_ref().unwrap_or(&q.strategy_id);
    ensure!(
        valid_id(id) && id.len() <= 48 && id != "baseline",
        "策略 ID 无效"
    );
    ensure!(!save || q.target_id.is_some(), "保存时须给出 target_id");
    ensure!(
        !q.replace || id == &q.strategy_id,
        "只能明确更新同一策略，不能覆盖其他策略"
    );
    p["id"] = json!(id);
    if let Some(name) = q.name {
        p["name"] = json!(name)
    } else if id != &q.strategy_id {
        p["name"] = json!(id)
    }
    let before = c.find(id).map(fingerprint).transpose()?;
    let after = fingerprint(&p)?;
    ensure!(
        q.expected_fingerprint
            .as_ref()
            .is_none_or(|expected| expected == &after),
        "与预期策略指纹不一致，请重新校验相同源码、参数及目标 ID"
    );
    let will_write = save && before.as_ref() != Some(&after);
    let mut sizing = None;
    let (strategy, sim, warmup) = if crate::workbench::calibration::selected(&p) {
        let parsed = crate::workbench::calibration::compile(&p)?;
        let layer = &parsed.profile.execution_modules;
        let resolved = layer.sizing()?;
        sizing = Some(
            json!({"method":"layered","principal":layer.allocation.principal,"resolved":resolved}),
        );
        let mut s = parsed.plan.strategy;
        s.risk.max_notional_usdt = resolved.cap;
        (
            s,
            parsed.profile.execution_modules.costs.simulation,
            parsed.plan.warmup_secs,
        )
    } else if crate::workbench::calibrated::selected(&p) {
        let profile = crate::workbench::calibrated::parse(&p)?;
        let layer = &profile.execution_modules;
        sizing = Some(
            json!({"method":"layered","principal":layer.allocation.principal,"resolved":layer.sizing()?}),
        );
        let a = &profile.execution_modules.calibrated;
        let job = crate::backtest::calibrated::snapshot(&profile, a.start, a.until)?;
        (job.strategy, job.simulation, 0)
    } else {
        let (plan, sim) = profile::compile(&p, symbol(&p), &Settings::default())?;
        (plan.strategy, sim, plan.warmup_secs)
    };
    c.put(p.clone(), save && !q.replace && will_write)?;
    let revision = if will_write {
        c.commit(
            ctx.db,
            ctx.access(),
            q.revision,
            format!("AI 保存策略 {id}"),
        )
        .await?
        .context("策略库已变化，请重新读取策略")?
        .revision
    } else {
        q.revision
    };
    Ok(
        json!({"strategy":brief(&p),"revision":revision,"valid":true,"saved":save,"changed":will_write,
        "fields":q.changes.keys().collect::<Vec<_>>(),"previous_fingerprint":before,"fingerprint":after,"compiled":compiled,
        "period_seconds":strategy.period_secs,"warmup_seconds":warmup,"capital":sim.capital,
        "leverage":strategy.leverage,"position_mode":if strategy.hedge{"hedge"}else{"one_way"},
        "sizing":sizing.unwrap_or_else(||json!(strategy.sizing)),"max_notional_usdt":strategy.risk.max_notional_usdt}),
    )
}
pub(super) async fn check(ctx: &Context<'_>, q: Draft) -> Result<Value> {
    draft(ctx, q, false).await
}
pub(super) async fn save(ctx: &Context<'_>, q: Draft) -> Result<Value> {
    draft(ctx, q, true).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Delete {
    /// strategy_list 返回的当前版本，版本不匹配时整批取消。
    revision: u64,
    /// 1 到 32 个精确 ID。不支持模糊匹配、系统基线和默认策略。
    strategy_ids: Vec<String>,
}

pub(super) async fn delete(ctx: &Context<'_>, q: Delete) -> Result<Value> {
    let c = Catalog::load(ctx.db, ctx.access(), None).await?;
    ensure!(c.revision == q.revision, "策略库版本已更新，请重新读取");
    ensure!(
        (1..=32).contains(&q.strategy_ids.len()),
        "一次须指定 1 到 32 个策略 ID"
    );
    let mut ids = Vec::new();
    let mut removed = Vec::new();
    for id in &q.strategy_ids {
        ensure!(
            valid_id(id) && id.len() <= 48 && id != "baseline",
            "策略 ID 无效"
        );
        ensure!(c.active["id"] != *id, "默认策略须先在工作台切换");
        ensure!(!ids.contains(&id.as_str()), "策略 ID 重复");
        let profile = c.find(id).context("当前版本没有该策略")?;
        removed.push(brief(profile));
        ids.push(id.as_str());
    }
    let saved = c
        .delete_many(ctx.db, ctx.access(), q.revision, &ids)
        .await?
        .context("策略库版本已更新，请重新读取")?;
    Ok(
        json!({"revision": saved.revision, "source_revision": q.revision,
              "active": saved.active["id"], "deleted": removed}),
    )
}

pub(super) async fn indicators(ctx: &Context<'_>, q: Search) -> Result<Value> {
    let c = Catalog::load(ctx.db, ctx.access(), None).await?;
    let query = q.filter.unwrap_or_default().to_lowercase();
    let rows: Vec<_> = c
        .indicator_catalog
        .iter()
        .filter(|v| {
            [&v.id, &v.name, &v.expression]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
        })
        .collect();
    Ok(
        json!({"revision":c.revision,"total":rows.len(),"offset":q.offset,"indicators":rows.into_iter().skip(q.offset).take(30).collect::<Vec<_>>()}),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Indicator {
    revision: u64,
    id: String,
    name: String,
    expression: String,
    /// price 叠加到价格图，separate 绘制在独立窗格。
    pane: String,
    /// 已存在的指标需要显式标明更新。系统会校验引用它的策略。
    #[serde(default)]
    replace: bool,
}
pub(super) async fn save_indicator(ctx: &Context<'_>, q: Indicator) -> Result<Value> {
    let mut c = Catalog::load(ctx.db, ctx.access(), None).await?;
    ensure!(q.revision == c.revision, "指标库已更新，请重新读取");
    let data = json!({"id":q.id,"name":q.name,"expression":q.expression,"pane":q.pane});
    let def = serde_json::from_value(data)?;
    let mut defs = c.indicator_catalog.clone();
    let mut groups = c.factor_groups.clone();
    if let Some(pos) = defs.iter().position(|d| d.id == q.id) {
        ensure!(q.replace, "已存在该指标，请使用新 ID 或明确更新");
        defs[pos] = def;
    } else {
        ensure!(!q.replace, "找不到要更新的指标");
        groups.push(Group {
            id: q.id.clone(),
            name: q.name,
            kind: "custom".into(),
            outputs: vec![q.id.clone()],
        });
        defs.push(def);
    }
    c.library(LibraryUpdate {
        indicator_catalog: defs,
        factor_groups: groups,
        renames: Default::default(),
    })?;
    let c = c
        .commit(
            ctx.db,
            ctx.access(),
            q.revision,
            format!("AI 保存指标 {}", q.id),
        )
        .await?
        .context("指标库版本冲突")?;
    Ok(json!({"revision":c.revision,"indicator":q.id,"saved":true}))
}

#[cfg(test)]
mod composition_tests {
    use super::*;
    #[test]
    fn linked_modes_follow_the_same_budget_choice_in_edits_and_previews() -> Result<()> {
        let catalog = Catalog::default();
        let base = catalog.editable(catalog.find("ETH-A1").unwrap().clone())?;
        for key in [LINKED_MODE, "/rules/hedge"] {
            let shared = edit(&base, &Changes::from([(key.into(), json!(true))]))?;
            profile::validate(&shared)?;
            assert_eq!(brief(&shared)["hedge"], true);
            assert_eq!(shared["rules"]["hedge"], true);
            assert!(shared.pointer(LINKED_SHARE).is_none());
        }
        let split = edit(&base, &Changes::from([(LINKED_SHARE.into(), json!(40))]))?;
        profile::validate(&split)?;
        assert_eq!(brief(&split)["hedge"], true);
        let single = edit(&split, &Changes::from([(LINKED_SHARE.into(), Value::Null)]))?;
        profile::validate(&single)?;
        assert_eq!(brief(&single)["hedge"], false);
        let conflict = Changes::from([
            (LINKED_MODE.into(), json!(true)),
            ("/rules/hedge".into(), json!(false)),
        ]);
        assert!(edit(&base, &conflict).is_err());
        Ok(())
    }
    #[test]
    fn add_and_remove_optional_modules_without_creating_unrecognized_paths() -> Result<()> {
        let base = Catalog::default().find("A3-1").unwrap().clone();
        let edits = Changes::from([
            ("/rules/confirm_samples".to_owned(), json!(3)),
            ("/rules/risk/breakeven_pct".to_owned(), json!(1.2)),
            (
                "/rules/scores/atr".to_owned(),
                base["rules"]["indicator_library"][0]["id"].clone(),
            ),
        ]);
        let added = edit(&base, &edits)?;
        profile::validate(&added)?;
        let clear = edits.into_keys().map(|k| (k, Value::Null)).collect();
        assert_eq!(edit(&added, &clear)?, base);
        for path in [
            "/rules/mistake",
            "/rules/scores/unrecognized",
            "/id",
            "/workspace",
            "/components/typo",
        ] {
            assert!(edit(&base, &Changes::from([(path.to_owned(), json!(1))])).is_err());
        }
        Ok(())
    }
}
