//! Small ordered rules over explicitly named, stage-local measurements.
//! Assignments in a row see the same pre-row values. Later rows see their updates.
use super::expression::{Expr, Math, parse};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Debug)]
pub(super) enum Node {
    Number(f64),
    Slot(usize),
    Apply(Math, Vec<Node>),
}

impl Node {
    pub(super) fn compile(expr: &str, names: &[String]) -> Result<Self> {
        Self::bind(parse(expr)?, names)
    }
    fn bind(e: Expr, names: &[String]) -> Result<Self> {
        Ok(match e {
            Expr::Number(v) => Self::Number(v),
            Expr::Name(n) => Self::Slot(
                names
                    .iter()
                    .position(|k| k.eq_ignore_ascii_case(&n))
                    .with_context(|| format!("规则引用了未知或尚不可见的字段 {n}"))?,
            ),
            Expr::Call(n, exprs) => {
                let op = Math::named(&n).context("未知规则函数")?;
                ensure!(op.arity() == exprs.len(), "规则函数参数数目不匹配");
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
    pub(super) fn is_constant(&self) -> bool {
        match self {
            Self::Number(_) => true,
            Self::Slot(_) => false,
            Self::Apply(_, children) => children.iter().all(Self::is_constant),
        }
    }

    pub(super) fn value(&self, slots: &[f64]) -> Option<f64> {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    pub when: String,
    pub set: BTreeMap<String, String>,
}

#[derive(Debug)]
struct Line {
    when: Node,
    writes: Vec<(usize, Node)>,
}

#[derive(Debug)]
pub(crate) struct Program {
    inputs: usize,
    size: usize,
    lines: Vec<Line>,
}
impl Program {
    pub fn compile(
        inputs: &[&str],
        outputs: &[&str],
        memory: &[String],
        rules: &[Rule],
    ) -> Result<Self> {
        ensure!(
            rules.len() <= 64 && memory.len() <= 64,
            "每个阶段至多 64 条规则和 64 个记忆变量"
        );
        let mut names: Vec<String> = Vec::new();
        for key in inputs
            .iter()
            .chain(outputs)
            .copied()
            .chain(memory.iter().map(String::as_str))
        {
            ensure!(
                key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && crate::domain::valid_id(key)
                    && !key.contains('-')
                    && !names.iter().any(|x| x.eq_ignore_ascii_case(key)),
                "变量名称无效或重复 {key}"
            );
            names.push(key.to_owned());
        }
        let mut lines = Vec::new();
        for rule in rules {
            ensure!(
                crate::domain::valid_name(&rule.name) && (1..=16).contains(&rule.set.len()),
                "规则需要名称和 1–16 个动作"
            );
            let compile =
                |e: &str| Node::compile(e, &names).with_context(|| format!("规则 {}", rule.name));
            let mut writes = Vec::new();
            for (target, value) in &rule.set {
                let index = names
                    .iter()
                    .position(|name| name == target)
                    .filter(|i| *i >= inputs.len())
                    .with_context(|| format!("{} 不能写入 {target}", rule.name))?;
                writes.push((index, compile(value)?));
            }
            lines.push(Line {
                when: compile(&rule.when)?,
                writes,
            });
        }
        Ok(Self {
            inputs: inputs.len(),
            size: names.len(),
            lines,
        })
    }

    pub fn blank(&self) -> Vec<f64> {
        vec![0.; self.size]
    }

    pub fn evaluate<'a>(&self, input: &[f64], slots: &'a mut [f64]) -> Result<&'a mut [f64]> {
        ensure!(
            slots.len() == self.size && input.len() == self.inputs,
            "阶段变量数量不匹配"
        );
        slots[..self.inputs].copy_from_slice(input);
        for (i, line) in self.lines.iter().enumerate() {
            if line
                .when
                .value(slots)
                .with_context(|| format!("第 {} 条规则条件无法计算", i + 1))?
                == 0.
            {
                continue;
            }
            let mut next = [0.; 16];
            for (dst, (_, formula)) in next.iter_mut().zip(&line.writes) {
                *dst = formula
                    .value(slots)
                    .filter(|v| v.is_finite() && v.abs() <= 1e18)
                    .with_context(|| format!("第 {} 条规则动作无法计算", i + 1))?;
            }
            for ((index, _), value) in line.writes.iter().zip(next) {
                slots[*index] = value;
            }
        }
        Ok(&mut slots[self.inputs..])
    }
}
