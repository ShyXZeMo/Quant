//! Ordered, bounded selectors. An entry formula cannot refer to a later quote,
//! stop, release or the result of a higher-priority execution decision.
use super::{Changes, Policy, Rule, bps, fraction};
use crate::strategy::program::Node;
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Rules {
    entry: Vec<Selector>,
    pullback: Vec<Selector>,
    order_inputs: bool,
}

// Keep the original state layout when the extra inputs are not referenced.
// They are captured at planning time, never reread from future fills.
const ORDER_INPUTS: [&str; 7] = [
    "order.principal",
    "order.equity",
    "order.leverage",
    "order.lot_size",
    "order.quote",
    "order.mark",
    "order.factor",
];

struct Selector {
    condition: Node,
    expressions: Vec<(Field, Node)>,
    deep: Option<f64>,
    entry: bool,
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Field {
    PlanShare,
    PilotLots,
    Pullback,
    AddLots,
    AddMultiple,
    AddScale,
    DeepLots,
    PilotBps,
    AddBps,
    DeepBps,
}

impl Field {
    fn write(self, target: &mut Changes, n: f64) -> Result<()> {
        ensure!(n.is_finite(), "分仓公式返回无效值");
        let lots = || -> Result<u32> {
            ensure!(
                (0.0..=u32::MAX as f64).contains(&n) && n.fract() == 0.,
                "张数公式必须返回非负整数，可使用 FLOOR"
            );
            Ok(n as u32)
        };
        let occupied = match self {
            Self::PlanShare => target.plan_share.replace(n).is_some(),
            Self::PilotLots => target.pilot_lots.replace(lots()?).is_some(),
            Self::Pullback => target.pullback.replace(n).is_some(),
            Self::AddLots => target.add_lots.replace(lots()?).is_some(),
            Self::AddMultiple => target.add_multiple.replace(n).is_some(),
            Self::AddScale => target.add_scale.replace(n).is_some(),
            Self::DeepLots => target.deep_lots.replace(lots()?).is_some(),
            Self::PilotBps => target.pilot_bps.replace(n).is_some(),
            Self::AddBps => target.add_bps.replace(n).is_some(),
            Self::DeepBps => target.deep_bps.replace(n).is_some(),
        };
        ensure!(!occupied, "同一个分仓字段只能用数值或公式中的一种");
        Ok(())
    }
}

impl Selector {
    fn compile(rule: &Rule, names: &[String], deep: Option<f64>, entry: bool) -> Result<Self> {
        check_set(&rule.set, deep, entry)?;
        let condition = Node::compile(&rule.when, names)?;
        let mut expressions = vec![];
        let mut shape = rule.set.clone();
        for (name, expr) in &rule.compute {
            let key: Field = serde_json::from_value(serde_json::Value::String(name.clone()))
                .with_context(|| format!("未知分仓输出 {name}"))?;
            let value = Node::compile(expr, names).with_context(|| format!("计算 {name}"))?;
            // Validate the field and phase even when this condition is false
            // throughout the entire available history.
            let sample = if value.is_constant() {
                value.value(&[]).context("分仓常量公式无效")?
            } else {
                match key {
                    Field::Pullback => deep.unwrap_or(1.) / 2.,
                    _ => 1.,
                }
            };
            key.write(&mut shape, sample)?;
            expressions.push((key, value));
        }
        check_set(&shape, deep, entry)?;
        Ok(Self {
            condition,
            expressions,
            deep,
            entry,
        })
    }
    fn evaluate(&self, rule: &Rule, slots: &[f64]) -> Result<Changes> {
        let mut result = rule.set.clone();
        for (field, expr) in &self.expressions {
            field.write(
                &mut result,
                expr.value(slots).context("分仓赋值公式无法求值")?,
            )?;
        }
        if !self.expressions.is_empty() {
            check_set(&result, self.deep, self.entry)?;
        }
        Ok(result)
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Choices {
    pub plan_share: f64,
    pub pilot_lots: u32,
    pub pullback: f64,
    pub add_lots: u32,
    pub add_multiple: Option<f64>,
    pub add_scale: f64,
    pub deep_lots: u32,
    pub pilot_bps: f64,
    pub add_bps: f64,
    pub deep_bps: f64,
    pub tags: BTreeSet<String>,
    slots: Vec<f64>,
}

impl Choices {
    fn apply(&mut self, rules: &[Rule], checks: &[Selector]) -> Result<()> {
        for (rule, check) in rules.iter().zip(checks) {
            let matched = check
                .condition
                .value(&self.slots)
                .with_context(|| format!("分仓规则 {} 无法求值", rule.tag))?
                != 0.;
            if matched {
                self.tags.insert(rule.tag.clone());
                let p = check
                    .evaluate(rule, &self.slots)
                    .with_context(|| format!("分仓规则 {}", rule.tag))?;
                self.plan_share = p.plan_share.unwrap_or(self.plan_share);
                self.pilot_lots = p.pilot_lots.unwrap_or(self.pilot_lots);
                self.pullback = p.pullback.unwrap_or(self.pullback);
                self.add_lots = p.add_lots.unwrap_or(self.add_lots);
                self.add_multiple = p.add_multiple.or(self.add_multiple);
                self.add_scale = p.add_scale.unwrap_or(self.add_scale);
                self.deep_lots = p.deep_lots.unwrap_or(self.deep_lots);
                self.pilot_bps = p.pilot_bps.unwrap_or(self.pilot_bps);
                self.add_bps = p.add_bps.unwrap_or(self.add_bps);
                self.deep_bps = p.deep_bps.unwrap_or(self.deep_bps);
            }
            self.slots.push(f64::from(matched));
        }
        Ok(())
    }
}

fn push(names: &mut Vec<String>, key: &str) -> Result<()> {
    ensure!(
        key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && crate::domain::valid_id(key)
            && !key.contains('-')
            && !names.iter().any(|x| x.eq_ignore_ascii_case(key)),
        "分仓变量名无效或重复 {key}"
    );
    names.push(key.into());
    Ok(())
}

fn check_set(s: &Changes, deep: Option<f64>, entry: bool) -> Result<()> {
    ensure!(
        entry
            || s.plan_share.is_none()
                && s.pilot_lots.is_none()
                && s.pullback.is_none()
                && s.pilot_bps.is_none(),
        "追加规则不能改写首仓计划"
    );
    ensure!(
        s.plan_share.is_none_or(fraction)
            && s.pilot_lots != Some(0)
            && s.pullback
                .is_none_or(|v| fraction(v) && deep.is_none_or(|d| v < d))
            && s.add_multiple.is_none_or(|v| (0.0..=1e6).contains(&v))
            && s.add_scale.is_none_or(|v| (0.0..=1.).contains(&v))
            && [s.pilot_bps, s.add_bps, s.deep_bps]
                .into_iter()
                .flatten()
                .all(bps)
            && (deep.is_some() || s.deep_lots.is_none() && s.deep_bps.is_none()),
        "分仓规则的价格或数量限制无效"
    );
    Ok(())
}
impl Rules {
    pub(super) fn compile(cfg: &Policy) -> Result<Self> {
        let inputs = &cfg.calibrated.inputs;
        ensure!(
            inputs.len() <= 64 && cfg.entry_rules.len() + cfg.pullback_rules.len() <= 64,
            "分仓变量或规则过多"
        );
        let mut names = vec![
            "side".to_owned(),
            "loss_age_secs".to_owned(),
            "atr".to_owned(),
        ];
        for k in inputs {
            push(&mut names, k)?;
        }
        let order_inputs = cfg.entry_rules.iter().chain(&cfg.pullback_rules).any(|r| {
            r.when.to_ascii_lowercase().contains("order.")
                || r.compute
                    .values()
                    .any(|expr| expr.to_ascii_lowercase().contains("order."))
        });
        if order_inputs {
            names.extend(ORDER_INPUTS.map(String::from));
        }
        let mut bind = |rules: &[Rule], entry: bool| -> Result<Vec<Selector>> {
            if !entry {
                push(&mut names, "adverse_bps")?;
            }
            rules
                .iter()
                .map(|r| {
                    let at = || format!("规则 {}", r.tag);
                    let n = Selector::compile(r, &names, cfg.allocation.deep_pullback, entry)
                        .with_context(at)?;
                    push(&mut names, &r.tag).with_context(at)?;
                    Ok(n)
                })
                .collect()
        };
        Ok(Self {
            order_inputs,
            entry: bind(&cfg.entry_rules, true)?,
            pullback: bind(&cfg.pullback_rules, false)?,
        })
    }

    pub fn entry(
        &self,
        cfg: &Policy,
        side: f64,
        loss_age_secs: f64,
        atr: f64,
        inputs: &BTreeMap<String, f64>,
        order: [f64; ORDER_INPUTS.len()],
    ) -> Result<Choices> {
        let mut slots = vec![side, loss_age_secs, atr];
        ensure!(
            inputs.len() == cfg.calibrated.inputs.len(),
            "信号特征数量与策略不符"
        );
        for k in &cfg.calibrated.inputs {
            slots.push(
                *inputs
                    .get(k)
                    .with_context(|| format!("校准信号缺少特征 {k}"))?,
            );
        }
        if self.order_inputs {
            slots.extend(order);
        }
        let p = &cfg.protection;
        let mut result = Choices {
            plan_share: 1.,
            pilot_lots: u32::MAX,
            pullback: cfg.allocation.pullback,
            add_lots: u32::MAX,
            add_multiple: None,
            add_scale: 1.,
            deep_lots: u32::MAX,
            pilot_bps: p.pilot_bps,
            add_bps: p.add_bps,
            deep_bps: p.deep_bps,
            tags: BTreeSet::new(),
            slots,
        };
        result.apply(&cfg.entry_rules, &self.entry)?;
        Ok(result)
    }
    pub fn pullback(
        &self,
        cfg: &Policy,
        mut choices: Choices,
        adverse_bps: f64,
    ) -> Result<Choices> {
        choices.slots.push(adverse_bps);
        choices.apply(&cfg.pullback_rules, &self.pullback)?;
        Ok(choices)
    }
}
