//! Lower saved profiles and draft inputs through the same compiler. The editor
//! can check a configuration without a market connection or a selected tape.
use super::replay::Settings;
use crate::{
    config::Simulation,
    strategy::{self, Plan},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub(super) fn validate(p: &Value) -> Result<()> {
    let symbol = p["rules"]["contract"]
        .as_str()
        .or_else(|| p["execution_modules"]["context"]["contract"].as_str())
        .unwrap_or("ETH_USDT");
    compile(p, symbol, &Settings::default()).map(|_| ())
}

pub(crate) fn compile(p: &Value, symbol: &str, settings: &Settings) -> Result<(Plan, Simulation)> {
    crate::exchange::private::BitgetMargin::from_profile(p)?;
    let staged = p.get("execution_modules").is_some();
    if staged && !p["execution_modules"]["context"].is_object() || !p["a1_full"].is_null() {
        bail!(
            "分仓模块依赖独立行情或历史模型，当前仅保留原配置供查看和导出。可在工作台选择 ETH-A1 无校准分仓。"
        )
    }
    let mut item = if p["rules"]["format"] == "gatequant.factors.v1" {
        let mut row = p.clone();
        if let Some(object) = row.as_object_mut() {
            object.remove("execution_modules");
            object.remove("bitget_margin_mode");
        }
        row.as_object_mut()
            .context("无效的策略对象")?
            .remove("performance_risk");
        let size = row["rules"]
            .as_object_mut()
            .and_then(|m| m.remove("sizing"));
        let mut imported = strategy::import_strategy(&serde_json::to_vec(
            &json!({"format":"gatequant.profile.v1","profile":row}),
        )?)?;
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
    let plan = Plan::compile(&item.strategy)?;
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
