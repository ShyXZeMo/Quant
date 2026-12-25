//! Ordered, bounded selectors. An entry formula cannot refer to a later quote,
//! stop, release or the result of a higher-priority execution decision.
use super::{Changes, Policy, Rule, bps, fraction};
use crate::strategy::expression::{Expr, Math, parse};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

enum Node {
    Number(f64),
    Slot(usize),
    Apply(Math, Vec<Node>),
}

impl Node {
    fn bind(e: Expr, names: &[String]) -> Result<Self> {
        Ok(match e {
            Expr::Number(v) => Self::Number(v),
            Expr::Name(n) => Self::Slot(
                names
                    .iter()
                    .position(|k| k.eq_ignore_ascii_case(&n))
                    .with_context(|| format!("分仓规则引用了未知或尚不可见的字段 {n}"))?,
            ),
            Expr::Call(n, exprs) => {
                let op = Math::named(&n).context("未知分仓函数")?;
                ensure!(op.arity() == exprs.len(), "分仓函数参数数目不匹配");
                Self::Apply(
                    op,
                    exprs
                        .into_iter()
                        .map(|e| Self::bind(e, names))
                        .collect::<Result<_>>()?,
                )
            }
        })
    }
    fn value(&self, slots: &[f64]) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            Self::Slot(i) => slots.get(*i).copied(),
            Self::Apply(op, children) => {
                let mut values = [None; 3];
                for (out, node) in values.iter_mut().zip(children) {
                    *out = node.value(slots);
                }
                op.apply(&values)
            }
        }
    }
}

pub(crate) struct Rules {
    entry: Vec<Node>,
    pullback: Vec<Node>,
}

#[derive(Clone, Debug)]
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
    fn apply(&mut self, rules: &[Rule], checks: &[Node]) -> Result<()> {
        for (rule, check) in rules.iter().zip(checks) {
            let matched = check
                .value(&self.slots)
                .with_context(|| format!("分仓规则 {} 无法求值", rule.tag))?
                != 0.;
            if matched {
                self.tags.insert(rule.tag.clone());
                let p = &rule.set;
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
        let mut bind = |rules: &[Rule], entry: bool| -> Result<Vec<Node>> {
            if !entry {
                push(&mut names, "adverse_bps")?;
            }
            rules
                .iter()
                .map(|r| {
                    check_set(&r.set, cfg.allocation.deep_pullback, entry)?;
                    let n = Node::bind(parse(&r.when)?, &names)?;
                    push(&mut names, &r.tag)?;
                    Ok(n)
                })
                .collect()
        };
        Ok(Self {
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
