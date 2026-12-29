//! Lower saved profiles and draft inputs through the same compiler. The editor
//! can check a configuration without a market connection or a selected tape.
use super::replay::Settings;
use crate::{
    config::Simulation,
    exchange::venue::MarketGroup,
    strategy::{self, Plan},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

/// A missing request inherits the saved policy. A supplied new policy is
/// complete. Old additive inputs remain readable without changing old jobs.
pub(crate) fn data_sources(p: &Value) -> Result<Option<crate::market::sources::DataSources>> {
    crate::market::sources::Backfill::from_profile(p)?;
    let Some(value) = p.get("data_sources") else {
        return Ok(None);
    };
    ensure!(
        p.get("aggregate_exchanges").is_none(),
        "请只保留一种行情配置"
    );
    let spec: crate::market::sources::DataSources =
        serde_json::from_value(value.clone()).context("数据源配置格式错误")?;
    spec.validate()?;
    ensure!(
        !super::calibration::selected(p) && !super::calibrated::selected(p),
        "已绑定快照的模型使用原始数据源"
    );
    Ok(Some(spec))
}

pub(crate) fn selection(
    p: &Value,
    request: Option<crate::market::sources::DataSources>,
    legacy: Option<MarketGroup>,
) -> Result<(Option<crate::market::sources::DataSources>, MarketGroup)> {
    let saved = data_sources(p)?;
    if let Some(settings) = request {
        ensure!(
            legacy.is_none(),
            "不能同时传入 data_sources 和 aggregate_exchanges"
        );
        settings.validate()?;
        return Ok((
            (settings != Default::default()).then_some(settings),
            MarketGroup::new(),
        ));
    }
    if legacy.is_some() && saved.is_some() {
        anyhow::bail!("策略已经使用独立行情配置，请改用 data_sources")
    }
    Ok((saved, interest_markets(p, legacy)?))
}

/// Only new requests inherit the strategy default. Stored jobs always keep
/// their own resolved set, including an intentionally empty one.
pub(crate) fn interest_markets(p: &Value, selected: Option<MarketGroup>) -> Result<MarketGroup> {
    if let Some(group) = selected {
        return Ok(group);
    }
    let Some(value) = p.get("aggregate_exchanges") else {
        return Ok(MarketGroup::new());
    };
    let group: MarketGroup = serde_json::from_value(value.clone())
        .context("持仓量附加交易所须为 Gate、Bitget、OKX 或币安的代码列表")?;
    ensure!(
        group.is_empty() || (!super::calibration::selected(p) && !super::calibrated::selected(p)),
        "已绑定信号模型的策略不能更改聚合行情"
    );
    Ok(group)
}

pub(crate) fn validate(p: &Value) -> Result<()> {
    data_sources(p)?;
    if super::calibration::selected(p) || super::calibrated::selected(p) {
        interest_markets(p, None)?;
    }
    if super::calibration::selected(p) {
        return super::calibration::compile(p).map(|_| ());
    }
    if super::calibrated::selected(p) {
        return super::calibrated::parse(p).map(|_| ());
    }
    let symbol = p["rules"]["contract"]
        .as_str()
        .or_else(|| p["execution_modules"]["context"]["contract"].as_str())
        .unwrap_or("ETH_USDT");
    compile(p, symbol, &Settings::default()).map(|_| ())
}

pub(crate) fn compile(p: &Value, symbol: &str, settings: &Settings) -> Result<(Plan, Simulation)> {
    ensure!(
        !super::calibrated::selected(p),
        "已选择历史校准指令，请在回测页使用匹配归档。历史指令不能用于实时交易"
    );
    ensure!(
        p.get("projection").is_none(),
        "精细撮合请从已保存的策略直接运行，或使用对应数据源回测"
    );
    let mut base = p.clone();
    let sources = data_sources(p)?;
    let markets = interest_markets(p, None)?;
    if let Some(object) = base.as_object_mut() {
        object.remove("aggregate_exchanges");
        object.remove("data_sources");
        object.remove("backfill_exchanges");
    }
    let components = base.as_object_mut().and_then(|m| m.remove("components"));
    let p = &base;
    crate::exchange::private::MarginMode::from_profile(p)?;
    let staged = p.get("execution_modules").is_some();
    if staged && !p["execution_modules"]["context"].is_object() || !p["a1_full"].is_null() {
        bail!(
            "分仓模块依赖独立行情或历史模型，当前仅保留原配置供查看和导出。可在工作台选择 ETH-A1 无校准分仓。"
        )
    }
    let mut item = if p["rules"]["format"] == "gatequant.factors.v1" {
        let mut row = p.clone();
        if let Some(text) = row["rules"].as_object_mut().and_then(|m| m.remove("qxs")) {
            ensure!(
                text.as_str().is_some_and(|s| s.len() <= 262144),
                "策略源码格式无效"
            );
        }
        if let Some(object) = row.as_object_mut() {
            object.remove("execution_modules");
            object.remove("bitget_margin_mode");
            object.remove("margin_mode");
        }
        row.as_object_mut()
            .context("无效的策略对象")?
            .remove("performance_risk");
        if let Some(override_leverage) = settings.leverage {
            row["rules"]["leverage"] = json!(override_leverage);
        }
        ensure!(
            !staged
                || ["allocation", "reductions", "sizing"]
                    .iter()
                    .all(|k| row["rules"].get(*k).is_none()),
            "联动执行与独立追加、减仓或仓位算法重复，请保留一套执行设置"
        );
        let size = row["rules"]
            .as_object_mut()
            .and_then(|m| m.remove("sizing"));
        let mut imported = strategy::lower_profile(row)?;
        if let Some(v) = size {
            imported.strategy.sizing = super::sizing(&v)?;
        }
        imported
    } else {
        super::score::translate(p, symbol, settings.leverage)?
    };
    ensure!(item.strategy.symbol == symbol, "策略合约和回测合约不一致");
    if staged {
        super::stages::apply(p, &mut item)?;
    }
    if let Some(n) = settings.leverage {
        item.strategy.leverage = n;
    }
    if let Some(limit) = settings.max_notional_usdt {
        let cap = &mut item.strategy.risk.max_notional_usdt;
        ensure!(
            limit > 0. && cap.is_none_or(|n| limit <= n),
            "账户名义上限须为正数且不得超过策略上限"
        );
        *cap = Some(limit);
    }
    if let Some(request) = settings.fixed_notional_usdt {
        let strategy::Sizing::Fixed { notional_usdt } = &mut item.strategy.sizing else {
            bail!("只有固定名义金额策略可以按账户修改每笔金额")
        };
        *notional_usdt = request;
    }
    let mut policy = serde_json::to_value(strategy::Performance::default())?;
    if !p["rules"].is_object() && p["decay_action"].is_string() {
        policy["decay_action"] = p["decay_action"].clone();
    }
    if let Some(overrides) = p.get("performance_risk").filter(|p| !p.is_null()) {
        let fields = overrides.as_object().context("绩效风控须是对象")?;
        for (name, value) in fields {
            policy[name] = value.clone();
        }
    }
    item.strategy.risk.performance = Some(serde_json::from_value(policy)?);
    if let Some(v) = components {
        item.strategy.stages.components = Some(Box::new(
            serde_json::from_value(v).context("策略组件配置无效")?,
        ));
    }
    let plan = Plan::compile(&item.strategy)?;
    ensure!(
        (markets.is_empty() && !sources.as_ref().is_some_and(|s| s.custom_interest()))
            || plan.library.uses_open_interest(),
        "该策略没有使用持仓量，请移除附加交易所"
    );
    let mut sim = item.simulation.context("缺少成本与期初资金")?;
    if let Some(n) = settings.initial_usdt {
        sim.capital = n;
    }
    sim.validate()?;
    Ok((plan, sim))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::catalog::Catalog;

    #[test]
    fn optional_second_threshold_roundtrips_without_changing_the_original() -> Result<()> {
        let catalog = Catalog::default();
        let before = catalog.find("ETH-A1").unwrap();
        let settings = Settings::default();
        let old = compile(before, "ETH_USDT", &settings)?.0.strategy;
        assert_eq!(old.stages.max_adds, 1);
        let mut row = before.clone();
        row["execution_modules"]["allocation"]["deep_pullback"] = json!(0.02);
        let new = compile(&row, "ETH_USDT", &settings)?.0.strategy;
        assert_eq!(new.stages.max_adds, 2);
        assert_eq!(new.stages.deep_pullback_pct, Some(2.));
        assert_eq!(old.stages.pullback_pct, new.stages.pullback_pct);
        assert_eq!(old.stages.reserve_risk_usdt, new.stages.reserve_risk_usdt);
        row["execution_modules"]["allocation"]["deep_pullback"] = json!(0.0001);
        assert!(validate(&row).is_err());
        row["execution_modules"]["allocation"]["deep_pullback"] = json!(0.02);
        row["execution_modules"]["allocation"]["addition"] = json!("pilot");
        assert!(validate(&row).is_err());
        assert!(
            before["execution_modules"]["allocation"]
                .get("deep_pullback")
                .is_none()
        );
        let recorded: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/calibrated.json"))?;
        validate(&recorded)?;
        assert!(compile(&recorded, "ETH_USDT", &settings).is_err());
        Ok(())
    }

    #[test]
    fn bitget_margin_only_changes_exchange_execution() -> Result<()> {
        let library = Catalog::default();
        for id in ["A3-1", "D2-1", "ETH-A1"] {
            let mut row = library.find(id).unwrap().clone();
            let settings = Settings::default();
            let (plan, sim) = compile(&row, "ETH_USDT", &settings)?;
            for value in ["isolated", "crossed"] {
                row["bitget_margin_mode"] = json!(value);
                let (other, cost) = compile(&row, "ETH_USDT", &settings)?;
                assert_eq!(
                    serde_json::to_value(&plan.strategy)?,
                    serde_json::to_value(&other.strategy)?,
                    "{id}"
                );
                assert_eq!(
                    serde_json::to_value(&sim)?,
                    serde_json::to_value(&cost)?,
                    "{id}"
                );
            }
            row["bitget_margin_mode"] = json!("invalid");
            assert!(validate(&row).is_err());
        }
        Ok(())
    }
}
