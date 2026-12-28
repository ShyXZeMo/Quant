use super::super::{
    Indicator, Pane, Var,
    expression::{Expr, Math, parse},
    functions::Rolling,
    indicators::field,
};
use super::syntax::{assignment, head, ident, scalar};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub type Parameters = BTreeMap<String, Value>;

#[derive(Serialize, Debug)]
pub struct Input {
    pub name: String,
    pub kind: String,
    pub default: Value,
    pub value: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

struct Function {
    args: Vec<String>,
    body: Expr,
    line: usize,
}

#[derive(Default)]
pub(super) struct Environment {
    params: Parameters,
    names: BTreeSet<String>,
    functions: BTreeMap<String, Function>,
    pub inputs: Vec<Input>,
}

fn numeric(x: &Value) -> Result<f64> {
    let v = x.as_f64().context("参数必须是数值")?;
    ensure!(v.is_finite() && v.abs() <= 1e12, "参数数值越界");
    Ok(v)
}

fn built_in(id: &str) -> bool {
    Math::named(id).is_some()
        || Rolling::named(id).is_some()
        || matches!(
            id,
            "OI_AT"
                | "REC"
                | "THROTTLE"
                | "RUNLEN"
                | "BARSSINCE"
                | "VALUEWHEN"
                | "QUANTILE"
                | "PRIOR_QUANTILE"
                | "PERCENTRANK"
                | "MEDIAN"
                | "ROC"
                | "CHANGE"
                | "COUNT"
                | "EVERY"
                | "EXISTS"
                | "ZSCORE"
                | "ATR"
                | "STDIR"
                | "UTTRAIL"
                | "SUPERTREND"
                | "ST_SIDE"
                | "UTCROSS"
                | "CROSS"
                | "CROSSUNDER"
                | "QQETRAIL"
                | "HULL"
                | "RSI"
                | "STC"
                | "STCTURN"
        )
}

impl Environment {
    pub fn register(&mut self, id: &str) -> Result<String> {
        let name = ident(id)?;
        ensure!(
            name != "SELF" && field(&name).is_none() && self.names.insert(name.clone()),
            "名称重复或占用保留字 {id}"
        );
        Ok(name)
    }
    pub fn declare_input(&mut self, line: &str, overrides: &Parameters) -> Result<()> {
        let (declaration, raw) = assignment(line)?;
        let (kind, id) = head(declaration);
        let key = self.register(id)?;
        ensure!(
            self.inputs.len() < 64 && Var::named(&key).is_err(),
            "输入数量超限或名称与运行变量冲突 {id}"
        );
        let (default, range) = head(raw);
        let default = scalar(default)?;
        let value = overrides.get(&key).unwrap_or(&default);
        let (min, max) = if range.is_empty() {
            (None, None)
        } else {
            let (keyword, pair) = head(range);
            let (a, b) = head(pair);
            ensure!(
                keyword == "range" && kind != "bool",
                "请使用 range 最小值 最大值 声明数值范围"
            );
            let (a, b) = (numeric(&scalar(a)?)?, numeric(&scalar(b)?)?);
            ensure!(a <= b, "参数范围颠倒");
            (Some(a), Some(b))
        };
        for x in [&default, value] {
            match kind {
                "bool" => ensure!(x.is_boolean(), "{id} 需要 true 或 false"),
                "int" | "float" => {
                    let n = numeric(x)?;
                    ensure!(kind != "int" || x.is_i64() || x.is_u64(), "{id} 需要整数");
                    ensure!(
                        min.is_none_or(|a| a <= n) && max.is_none_or(|b| n <= b),
                        "{id} 超出范围 {range}"
                    );
                }
                _ => bail!("参数类型须为 int、float 或 bool"),
            }
        }
        self.inputs.push(Input {
            name: id.to_owned(),
            kind: kind.to_owned(),
            value: value.clone(),
            default: default.clone(),
            min,
            max,
        });
        self.params.insert(key, value.clone());
        Ok(())
    }
    pub fn validate(&self, overrides: &Parameters) -> Result<()> {
        for key in overrides.keys() {
            ensure!(self.params.contains_key(key), "没有声明参数 {key}");
        }
        for (id, f) in &self.functions {
            let call = Expr::Call(id.clone(), vec![Expr::Number(1.); f.args.len()]);
            self.expand(&call, &BTreeMap::new(), &mut vec![], &mut 256)
                .with_context(|| format!("第 {} 行，函数 {id}", f.line))?;
        }
        Ok(())
    }
    pub fn function(&mut self, line: &str, n: usize) -> Result<()> {
        let (decl, expr) = assignment(line)?;
        let (id, args) = decl
            .strip_suffix(')')
            .and_then(|s| s.split_once('('))
            .context("请使用 fn 名称(参数) = 表达式")?;
        let id = self.register(id.trim())?;
        ensure!(
            !built_in(&id) && self.functions.len() < 64,
            "函数已内置或函数总数超过 64"
        );
        let args = if args.trim().is_empty() {
            vec![]
        } else {
            args.split(',')
                .map(|s| ident(s.trim()))
                .collect::<Result<Vec<_>>>()?
        };
        ensure!(
            args.len() <= 4
                && args.iter().collect::<BTreeSet<_>>().len() == args.len()
                && !args.iter().any(|a| a == "SELF"),
            "函数参数必须唯一且最多 4 个"
        );
        self.functions.insert(
            id,
            Function {
                args,
                body: parse(expr)?,
                line: n,
            },
        );
        Ok(())
    }
    pub fn setting(&self, s: &str) -> Result<Value> {
        if let Some(v) = self.params.get(&s.to_ascii_uppercase()) {
            return Ok(v.clone());
        }
        if let Ok(literal) = scalar(s) {
            return Ok(literal);
        }
        let value = self
            .expand(&parse(s)?, &BTreeMap::new(), &mut vec![], &mut 256)?
            .constant()?;
        ensure!(value.abs() <= 1e12, "常量计算结果越界");
        Ok(if value.fract() == 0. {
            json!(value as i64)
        } else {
            json!(value)
        })
    }
    pub fn constant(&mut self, raw: &str) -> Result<()> {
        let (name, source) = assignment(raw)?;
        let key = self.register(name)?;
        ensure!(Var::named(&key).is_err(), "常量与运行变量冲突 {name}");
        let value = self.setting(source)?;
        if !value.is_boolean() {
            numeric(&value)?;
        }
        self.params.insert(key, value);
        Ok(())
    }
    pub fn require(&self, source: &str) -> Result<()> {
        let expr = self.expand(&parse(source)?, &BTreeMap::new(), &mut vec![], &mut 256)?;
        ensure!(expr.constant()? != 0., "参数约束未满足 {source}");
        Ok(())
    }

    fn expand(
        &self,
        expr: &Expr,
        locals: &BTreeMap<&str, &Expr>,
        stack: &mut Vec<String>,
        budget: &mut usize,
    ) -> Result<Expr> {
        ensure!(*budget > 0, "函数展开过长");
        *budget -= 1;
        match expr {
            Expr::Number(_) => Ok(expr.clone()),
            Expr::Name(s) => {
                if let Some(&arg) = locals.get(s.as_str()) {
                    let n = nodes(arg);
                    ensure!(n <= *budget, "函数展开过长");
                    *budget -= n;
                    return Ok(arg.clone());
                }
                if let Some(v) = self.params.get(s) {
                    return Ok(Expr::Number(if let Some(b) = v.as_bool() {
                        u8::from(b) as f64
                    } else {
                        numeric(v)?
                    }));
                }
                if s == "TRUE" || s == "FALSE" {
                    return Ok(Expr::Number(u8::from(s == "TRUE") as f64));
                }
                Ok(expr.clone())
            }
            Expr::Call(name, args) => {
                let args = args
                    .iter()
                    .map(|x| self.expand(x, locals, stack, budget))
                    .collect::<Result<Vec<_>>>()?;
                if let Some(f) = self.functions.get(name) {
                    ensure!(
                        args.len() == f.args.len(),
                        "{name} 需要 {} 个参数",
                        f.args.len()
                    );
                    ensure!(
                        stack.len() < 12 && !stack.contains(name),
                        "函数递归或调用层级超限 {name}"
                    );
                    let vars = f.args.iter().map(String::as_str).zip(&args).collect();
                    stack.push(name.clone());
                    let body = self
                        .expand(&f.body, &vars, stack, budget)
                        .with_context(|| format!("调用 {name}（第 {} 行）", f.line))?;
                    stack.pop();
                    Ok(body)
                } else {
                    ensure!(built_in(name), "未知函数 {name}");
                    if let Some(op) = Math::named(name) {
                        ensure!(
                            args.len() == op.arity(),
                            "{name} 需要 {} 个参数",
                            op.arity()
                        );
                    }
                    Ok(Expr::Call(name.clone(), args))
                }
            }
        }
    }
    pub fn expression(
        &self,
        source: &str,
        rule: bool,
        defs: &mut Vec<Indicator>,
    ) -> Result<String> {
        let base = parse(source)?;
        let mut expr = self.expand(&base, &BTreeMap::new(), &mut vec![], &mut 256)?;
        ensure!(
            nodes(&expr) <= 96,
            "展开后的公式超过 96 个节点，请拆为具名序列"
        );
        if rule {
            lower(&mut expr, defs)?;
        }
        if base == expr {
            return Ok(source.to_owned());
        }
        let result = render(&expr);
        parse(&result).context("展开后的公式超限，请拆为具名序列")?;
        Ok(result)
    }
}

fn nodes(expr: &Expr) -> usize {
    match expr {
        Expr::Call(_, args) => 1 + args.iter().map(nodes).sum::<usize>(),
        _ => 1,
    }
}

// Lift rolling expressions used inline into the same interned series DAG.
// Runtime state (entry, gain, etc.) can never enter indicator history.
fn lower(expr: &mut Expr, defs: &mut Vec<Indicator>) -> Result<()> {
    match expr {
        Expr::Name(id) if id == "TRUE" || id == "FALSE" => {
            *expr = Expr::Number(u8::from(id == "TRUE") as f64);
            return Ok(());
        }
        Expr::Name(id) if id.starts_with("RUNTIME.") => {
            Var::named(&id[8..])?;
            *id = id[8..].to_owned();
            return Ok(());
        }
        Expr::Name(id) if id.contains('.') => return Ok(()),
        Expr::Name(id) if defs.iter().any(|d| d.id.eq_ignore_ascii_case(id)) => {
            *id = format!("CUR.{id}");
            return Ok(());
        }
        Expr::Name(id) if Var::named(id).is_ok() => return Ok(()),
        Expr::Name(id) => ensure!(field(id).is_some(), "未知指标或运行变量 {id}"),
        Expr::Number(_) => return Ok(()),
        Expr::Call(name, args) if Math::named(name).is_some() => {
            for arg in args {
                lower(arg, defs)?
            }
            return Ok(());
        }
        Expr::Call(_, _) => {}
    }
    fn unqualify(expr: &mut Expr) -> Result<()> {
        match expr {
            Expr::Name(name) => {
                if let Some(id) = name.strip_prefix("CUR.") {
                    *name = id.to_owned()
                }
                ensure!(
                    !name.contains('.'),
                    "时序函数只能引用同周期序列，请先定义 let，再指定读取周期"
                );
            }
            Expr::Call(_, args) => {
                for a in args {
                    unqualify(a)?
                }
            }
            _ => {}
        }
        Ok(())
    }
    unqualify(expr)?;
    let expression = render(expr);
    let id = if let Some(d) = defs
        .iter()
        .find(|d| d.expression.eq_ignore_ascii_case(&expression))
    {
        d.id.clone()
    } else {
        let mut n = defs.len() + 1;
        while defs
            .iter()
            .any(|d| d.id.eq_ignore_ascii_case(&format!("qx_auto_{n}")))
        {
            n += 1;
        }
        let id = format!("qx_auto_{n}");
        let name = expression.chars().take(60).collect();
        defs.push(Indicator {
            id: id.clone(),
            name,
            expression,
            pane: Pane::Separate,
        });
        id
    };
    *expr = Expr::Name(format!("CUR.{}", id.to_ascii_uppercase()));
    Ok(())
}

pub(super) fn render(expr: &Expr) -> String {
    match expr {
        Expr::Name(id) => id.to_ascii_lowercase(),
        Expr::Number(number) => number.to_string(),
        Expr::Call(op, args)
            if matches!(
                op.as_str(),
                "+" | "-"
                    | "*"
                    | "/"
                    | "%"
                    | "^"
                    | "&&"
                    | "||"
                    | "=="
                    | "!="
                    | "<"
                    | ">"
                    | "<="
                    | ">="
            ) =>
        {
            format!("({} {op} {})", render(&args[0]), render(&args[1]))
        }
        Expr::Call(name, args) => format!(
            "{name}({})",
            args.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
    }
}

pub(super) fn overrides(input: &Parameters) -> Result<Parameters> {
    let mut out = Parameters::new();
    for (name, v) in input {
        ensure!(
            out.insert(ident(name)?, v.clone()).is_none(),
            "重复覆盖参数 {name}"
        );
    }
    Ok(out)
}

pub(super) fn group(mode: &str, threshold: f64) -> Value {
    json!({"mode":mode,"threshold":threshold,"rows":[]})
}
