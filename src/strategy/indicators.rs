//! Interned, topologically sorted series nodes. Named outputs are aliases to slots.
use super::expression::{Expr, Math, parse};
use super::functions::Rolling;
use crate::domain::valid_name;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Indicator {
    pub id: String,
    pub name: String,
    pub expression: String,
    #[serde(default)]
    pub pane: Pane,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Price,
    #[default]
    Separate,
}

#[derive(Copy, Clone, Hash, Eq, PartialEq, Debug)]
pub(super) enum Node {
    Open,
    High,
    Low,
    Close,
    Volume,
    Tr,
    Number(u64),
    Scalar(Math, [usize; 3]),
    Window(Rolling, usize, usize),
    Cross(usize, usize, bool),
    Trail(usize, u64),
    UtSignal(usize, bool),
    Rsi(usize, usize),
    Seed(usize, u64),
    Normalize(usize, usize, usize),
    Turn(usize, u64, u64),
    Trend(usize),
    Qqe(usize, usize),
}

fn field(s: &str) -> Option<Node> {
    Some(match s {
        "O" | "OPEN" => Node::Open,
        "H" | "HIGH" => Node::High,
        "L" | "LOW" => Node::Low,
        "C" | "CLOSE" => Node::Close,
        "V" | "VOL" | "VOLUME" => Node::Volume,
        "TR" => Node::Tr,
        _ => return None,
    })
}

#[derive(Debug, Default)]
pub struct Library {
    pub(super) nodes: Vec<Node>,
    warmups: Vec<usize>,
    outputs: BTreeMap<String, usize>,
}

impl Library {
    pub fn compile(defs: &[Indicator]) -> Result<Self> {
        ensure!(defs.len() <= 128, "一份快照最多 128 个指标");
        let mut builder = Builder::default();
        for def in defs {
            let name = def.id.to_ascii_uppercase();
            ensure!(
                (1..=32).contains(&name.len())
                    && name.as_bytes()[0].is_ascii_alphabetic()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && field(&name).is_none()
                    && Rolling::named(&name).is_none()
                    && Math::named(&name).is_none()
                    && !matches!(
                        name.as_str(),
                        "ATR"
                            | "RSI"
                            | "UTTRAIL"
                            | "HULL"
                            | "STC"
                            | "CROSS"
                            | "CROSSUNDER"
                            | "STDIR"
                            | "QQETRAIL"
                    ),
                "指标 ID 无效或占用保留字 {}",
                def.id
            );
            ensure!(valid_name(&def.name), "指标名无效 {}", def.id);
            ensure!(
                builder
                    .definitions
                    .insert(name, def.expression.as_str())
                    .is_none(),
                "指标 ID 重复 {}",
                def.id
            );
        }
        for def in defs {
            builder.resolve(&def.id.to_ascii_uppercase())?;
        }
        ensure!(builder.lib.warmup() <= 4096, "指标累计预热超过 4096 根");
        ensure!(builder.lib.nodes.len() <= 2048, "共享计算节点超过 2048 个");
        Ok(builder.lib)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    pub fn slot(&self, id: &str) -> Result<usize> {
        self.outputs
            .get(&id.to_ascii_uppercase())
            .copied()
            .with_context(|| format!("缺少指标 {id}"))
    }
    pub fn warmup_for(&self, slot: usize) -> usize {
        self.warmups[slot]
    }
    pub fn warmup(&self) -> usize {
        self.warmups.iter().copied().max().unwrap_or(0)
    }
}

#[derive(Default)]
struct Builder<'a> {
    definitions: HashMap<String, &'a str>,
    visiting: HashSet<String>,
    indices: HashMap<Node, usize>,
    lib: Library,
}

impl Builder<'_> {
    fn resolve(&mut self, name: &str) -> Result<usize> {
        if let Some(node) = field(name) {
            return Ok(self.intern(node, 1));
        }
        if let Some(&slot) = self.lib.outputs.get(name) {
            return Ok(slot);
        }
        let source = *self
            .definitions
            .get(name)
            .with_context(|| format!("未知行情字段或指标 {name}"))?;
        ensure!(self.visiting.insert(name.to_owned()), "循环依赖 {name}");
        // Resolve names before operators. Deep chains cannot multiply formula stack depth.
        let expr = parse(source).with_context(|| format!("指标 {name}"))?;
        let mut pending = vec![&expr];
        while let Some(item) = pending.pop() {
            match item {
                Expr::Name(id) => {
                    self.resolve(id)?;
                }
                Expr::Call(_, args) => pending.extend(args),
                _ => {}
            }
        }
        let slot = self
            .compile(&expr, 0)
            .with_context(|| format!("指标 {name}"))?;
        self.visiting.remove(name);
        self.lib.outputs.insert(name.to_owned(), slot);
        Ok(slot)
    }

    fn intern(&mut self, node: Node, warm: usize) -> usize {
        if let Some(&id) = self.indices.get(&node) {
            return id;
        }
        let id = self.lib.len();
        self.indices.insert(node, id);
        self.lib.nodes.push(node);
        self.lib.warmups.push(warm);
        id
    }

    fn warm(&self, i: usize) -> usize {
        self.lib.warmups[i]
    }
    fn constant(&mut self, n: f64) -> usize {
        self.intern(Node::Number(n.to_bits()), 1)
    }
    fn math(&mut self, op: Math, inputs: &[usize]) -> usize {
        let mut slots = [0; 3];
        slots[..inputs.len()].copy_from_slice(inputs);
        let warm = inputs.iter().map(|&id| self.warm(id)).max().unwrap_or(1);
        self.intern(Node::Scalar(op, slots), warm)
    }
    fn window(&mut self, op: Rolling, x: usize, n: usize) -> usize {
        let warm = self.warm(x) + n - usize::from(op != Rolling::Lag);
        self.intern(Node::Window(op, x, n), warm)
    }
    fn normalize(&mut self, x: usize, n: usize) -> usize {
        let lo = self.window(Rolling::Low, x, n);
        let hi = self.window(Rolling::High, x, n);
        self.intern(Node::Normalize(x, lo, hi), self.warm(hi))
    }

    fn compile(&mut self, expr: &Expr, depth: usize) -> Result<usize> {
        ensure!(depth <= 24, "指标表达式太深");
        let (name, args) = match expr {
            Expr::Name(id) => return self.resolve(id),
            Expr::Number(x) => return Ok(self.constant(*x)),
            Expr::Call(name, args) => (name.as_str(), args),
        };
        let arity = |n: usize| -> Result<()> {
            ensure!(n == args.len(), "{name} 需要 {n} 个参数");
            Ok(())
        };
        if let Some(op) = Math::named(name) {
            arity(op.arity())?;
            let inputs = args
                .iter()
                .map(|e| self.compile(e, depth + 1))
                .collect::<Result<Vec<_>>>()?;
            return Ok(self.math(op, &inputs));
        }
        if let Some(op) = Rolling::named(name) {
            arity(2)?;
            let x = self.compile(&args[0], depth + 1)?;
            let period = args[1].int(usize::from(op != Rolling::Lag), 500)?;
            return Ok(self.window(op, x, period));
        }
        use Node::*;
        Ok(match name {
            "ATR" | "STDIR" | "UTTRAIL" => {
                arity(if name == "ATR" { 1 } else { 2 })?;
                let period = if name == "UTTRAIL" {
                    args[1].int(1, 200)?
                } else {
                    args[0].int(1, 500)?
                };
                let tr = self.intern(Tr, 1);
                let atr = self.window(Rolling::Rma, tr, period);
                match name {
                    "ATR" => atr,
                    "STDIR" => {
                        let factor = self.constant(args[1].number(1e-12, 1000.)?);
                        let width = self.math(Math::Mul, &[atr, factor]);
                        self.intern(Trend(width), period)
                    }
                    _ => self.intern(Trail(atr, args[0].number(0.1, 100.)?.to_bits()), period + 1),
                }
            }
            "UTCROSS" => {
                arity(2)?;
                let trail = self.compile(&args[0], depth + 1)?;
                self.intern(UtSignal(trail, args[1].int(0, 1)? == 1), self.warm(trail))
            }
            "CROSS" | "CROSSUNDER" | "QQETRAIL" => {
                arity(2)?;
                let a = self.compile(&args[0], depth + 1)?;
                let b = self.compile(&args[1], depth + 1)?;
                let warm = self.warm(a).max(self.warm(b));
                if name == "QQETRAIL" {
                    self.intern(Qqe(a, b), warm)
                } else {
                    self.intern(Cross(a, b, name == "CROSS"), warm + 1)
                }
            }
            "HULL" => {
                arity(1)?;
                let n = args[0].int(2, 500)?;
                let root = (n as f64).sqrt().round() as usize;
                let c = self.intern(Close, 1);
                let short = self.window(Rolling::Wma, c, n / 2);
                let long = self.window(Rolling::Wma, c, n);
                let two = self.constant(2.);
                let double = self.math(Math::Mul, &[two, short]);
                let delta = self.math(Math::Sub, &[double, long]);
                let slot = self.window(Rolling::Wma, delta, root);
                self.lib.warmups[slot] = n + root;
                slot
            }
            "RSI" => {
                arity(2)?;
                let x = self.compile(&args[0], depth + 1)?;
                let n = args[1].int(1, 500)?;
                let p = self.window(Rolling::Lag, x, 1);
                let zero = self.constant(0.);
                let mut avg = |a, b| {
                    let diff = self.math(Math::Sub, &[a, b]);
                    let pos = self.math(Math::Max, &[zero, diff]);
                    self.window(Rolling::Rma, pos, n)
                };
                let up = avg(x, p);
                let down = avg(p, x);
                self.intern(Rsi(up, down), self.warm(up))
            }
            "STC" => {
                arity(4)?;
                let n = args[0].int(2, 300)?;
                let fast = args[1].int(2, 300)?;
                let slow = args[2].int(fast + 1, 500)?;
                let alpha = args[3].number(0.01, 1.)?.to_bits();
                let c = self.intern(Close, 1);
                let fast_id = self.intern(Seed(c, (2. / (1. + fast as f64)).to_bits()), 1);
                let slow_id = self.intern(Seed(c, (2. / (1. + slow as f64)).to_bits()), 1);
                let macd = self.math(Math::Sub, &[fast_id, slow_id]);
                let first = self.normalize(macd, n);
                let stage = self.intern(Seed(first, alpha), n);
                let second = self.normalize(stage, n);
                self.intern(Seed(second, alpha), 3 * slow + 2 * n)
            }
            "STCTURN" => {
                arity(3)?;
                let x = self.compile(&args[0], depth + 1)?;
                let lo = args[1].number(0., 100.)?;
                let hi = args[2].number(0., 100.)?;
                ensure!(lo < hi, "STCTURN 下界必须小于上界");
                let offset = usize::from(!matches!(self.lib.nodes[x], Seed(..)));
                self.intern(Turn(x, lo.to_bits(), hi.to_bits()), self.warm(x) + offset)
            }
            _ => bail!("未知函数 {name}"),
        })
    }
}
