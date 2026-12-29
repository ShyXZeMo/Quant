//! QuantXZeMo Strategy Script v1. Source is lowered to a portable, editable
//! factor snapshot and checked with the same plan builder used by replay.
mod bindings;
mod expand;
mod source;
mod syntax;

use super::{Indicator, Inspection, Library, Pane};
use crate::{
    domain::{valid_id, valid_name},
    workbench::{profile, replay::Settings},
};
use anyhow::{Context, Result, bail, ensure};
use bindings::Imports;
use expand::{Environment, group};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use syntax::{Line, assignment, head, lines, title};

pub use bindings::matched;
pub use expand::{Input, Parameters};
pub(crate) use source::equal;
pub use source::render;

pub const FORMAT: &str = "gatequant.profile.v1";
const GROUPS: [&str; 5] = ["market", "long", "short", "exit_long", "exit_short"];
const FORMULAS: [&str; 8] = [
    "size",
    "stop_long",
    "stop_short",
    "take_long",
    "take_short",
    "activation",
    "giveback",
    "wick",
];
const TOP: [&str; 8] = [
    "data_sources",
    "aggregate_exchanges",
    "backfill_exchanges",
    "execution_modules",
    "components",
    "performance_risk",
    "margin_mode",
    "bitget_margin_mode",
];
const MODULES: [&str; 6] = [
    "allocation",
    "execution",
    "sizing",
    "scores",
    "events",
    "reductions",
];

#[derive(Debug, Serialize)]
pub struct Compiled {
    pub profile: Value,
    pub inputs: Vec<Input>,
    pub inspection: Inspection,
}

impl Compiled {
    /// Attach the original source only to editable files. Execution and
    /// historical replay always use the validated, pinned rules.
    pub fn editable(mut self, source: &str) -> Result<Self> {
        let text = source::effective(source, &self.inputs);
        self.profile["rules"]["qxs"] = json!(text);
        ensure!(
            serde_json::to_vec(&self.profile)?.len() <= 262144,
            "含源码的策略超过 256 KiB，请精简注释或声明"
        );
        Ok(self)
    }
    pub fn native(&self) -> Result<super::Imported> {
        let symbol = self.profile["rules"]["contract"]
            .as_str()
            .context("缺少策略合约")?;
        let (plan, sim) = profile::compile(&self.profile, symbol, &Settings::default())?;
        Ok(super::Imported {
            strategy: plan.strategy,
            simulation: Some(sim),
            notes: vec![],
        })
    }
    pub fn document(&self) -> Value {
        json!({"format":FORMAT,"profile":self.profile})
    }
}

fn defaults() -> Value {
    let groups: serde_json::Map<_, _> = GROUPS
        .into_iter()
        .map(|s| (s.to_owned(), group("all", 1.)))
        .collect();
    json!({"rules":{
        "format":"gatequant.factors.v1","timing":"close","first":false,"hedge":false,"max_adds":0,
        "leverage":1,"warmup":0,"clean_warmup":0,"indicator_library":[],"groups":groups,
        "risk":{"size":"1","stop_long":"2","stop_short":"2","trailing":false,
            "activation":"1","giveback":"50","wick":"0","tighten":[]},
        "replay":{"capital_usdt":1000,"fee_per_side_pct":0.04,"slippage_per_side_pct":0,
            "spread_full_pct":0,"maintenance_pct":0.5}
    }})
}

struct Builder<'a> {
    env: Environment,
    imports: Imports<'a>,
    defs: Vec<Indicator>,
    profile: Value,
    declared: BTreeSet<String>,
    locations: BTreeMap<String, usize>,
}

impl Builder<'_> {
    fn once(&mut self, name: &str) -> Result<()> {
        ensure!(self.declared.insert(name.to_owned()), "重复设置 {name}");
        Ok(())
    }
    fn declare(&mut self, line: &Line, params: &Parameters) -> Result<()> {
        let (command, raw) = head(&line.text);
        match command {
            "strategy" => {
                self.once(command)?;
                let (id, name) = head(raw);
                let label = title(name, id)?;
                ensure!(
                    valid_id(id)
                        && id.len() <= 48
                        && id != "baseline"
                        && valid_name(&label)
                        && label.chars().count() <= 64,
                    "策略 ID 或名称无效"
                );
                self.profile["id"] = json!(id);
                self.profile["name"] = json!(label);
            }
            "symbol" => {
                self.once(command)?;
                ensure!(valid_id(raw), "无效合约 {raw}");
                self.profile["rules"]["contract"] = json!(raw)
            }
            "period" => {
                self.once(command)?;
                let n = raw
                    .strip_suffix('m')
                    .context("主周期应为 5m、15m、30m 或 60m")?
                    .parse::<u32>()?;
                ensure!(
                    [5, 15, 30, 60].contains(&n),
                    "主周期应为 5m、15m、30m 或 60m"
                );
                self.profile["rules"]["minutes"] = json!(n);
            }
            "input" => self.env.declare_input(raw, params)?,
            "fn" => self.env.function(raw, line.n)?,
            "use" => self.imports.declare(raw, &mut self.env, line.n)?,
            "state" | "let" | "plot" => {
                let id = head(assignment(raw)?.0).0;
                let key = self.env.register(id)?;
                self.locations.insert(key, line.n);
            }
            _ => {}
        }
        Ok(())
    }

    fn define(&mut self, line: &Line) -> Result<()> {
        let (command, raw) = head(&line.text);
        if command == "use" {
            self.imports
                .emit(head(raw).0, &mut self.env, &mut self.defs)?;
        } else if matches!(command, "let" | "plot" | "state") {
            let (decl, expr) = assignment(raw)?;
            let (id, label) = head(decl);
            let name = title(label, id)?;
            let expr = if command == "state" {
                let (seed, update) = expr
                    .split_once("->")
                    .context("请使用 state 名称 = 初值 -> 更新表达式")?;
                format!("REC({}, {})", seed.trim(), update.trim())
            } else {
                expr.to_owned()
            };
            let expression = self.env.expression(&expr, false, &mut self.defs)?;
            let pane = if command == "plot" {
                Pane::Price
            } else {
                Pane::Separate
            };
            self.defs.push(Indicator {
                id: id.to_owned(),
                expression,
                name,
                pane,
            });
        }
        ensure!(self.defs.len() <= 128, "策略最多 128 个序列");
        Ok(())
    }

    fn setting(&mut self, raw: &str) -> Result<()> {
        let (key, value) = assignment(raw)?;
        self.once(key)?;
        let rules = &mut self.profile["rules"];
        if key == "timing" {
            ensure!(
                matches!(value, "close" | "intrabar"),
                "timing 应为 close 或 intrabar"
            );
            rules[key] = json!(value);
            return Ok(());
        }
        let value = self.env.setting(value)?;
        if let Some(id) = key.strip_prefix("risk.") {
            ensure!(
                matches!(
                    id,
                    "max_notional_usdt"
                        | "long_share_pct"
                        | "take_roe_pct"
                        | "breakeven_pct"
                        | "trailing_points_pct"
                        | "max_holding_secs"
                        | "daily_loss_pct"
                        | "loss_limit"
                        | "cooldown_secs"
                        | "exit_on_opposite"
                        | "trailing"
                ),
                "未知风控设置 {id}"
            );
            rules["risk"][id] = value;
        } else if let Some(id) = key.strip_prefix("replay.") {
            ensure!(
                matches!(
                    id,
                    "capital_usdt"
                        | "fee_per_side_pct"
                        | "slippage_per_side_pct"
                        | "spread_full_pct"
                        | "maintenance_pct"
                        | "start_month"
                        | "end_month"
                        | "normalized"
                ),
                "未知回测设置 {id}"
            );
            rules["replay"][id] = value;
        } else {
            ensure!(
                matches!(
                    key,
                    "first"
                        | "hedge"
                        | "leverage"
                        | "max_adds"
                        | "warmup"
                        | "clean_warmup"
                        | "confirm_samples"
                        | "percentage_budget"
                ),
                "未知策略设置 {key}"
            );
            rules[key] = value;
        }
        Ok(())
    }
    fn rule(&mut self, s: &str) -> Result<String> {
        self.env.expression(s, true, &mut self.defs)
    }
    fn statement(&mut self, line: &Line) -> Result<()> {
        let (command, raw) = head(&line.text);
        match command {
            "strategy" | "symbol" | "period" | "input" | "fn" | "let" | "state" | "plot"
            | "use" | "const" => {}
            "require" => self.env.require(raw)?,
            "set" => self.setting(raw)?,
            "module" => {
                let (key, value) = assignment(raw)?;
                self.once(key)?;
                let v = syntax::scalar(value)?;
                if TOP.contains(&key) {
                    self.profile[key] = v;
                } else {
                    ensure!(MODULES.contains(&key), "未知模块 {key}");
                    ensure!(
                        key != "reductions" || !self.declared.contains("reduce"),
                        "请勿重复定义减仓模块"
                    );
                    self.profile["rules"][key] = v;
                }
            }
            "group" => {
                let (id, tail) = head(raw);
                ensure!(GROUPS.contains(&id), "未知条件组 {id}");
                self.once(&format!("group.{id}"))?;
                self.locations.insert(id.to_owned(), line.n);
                let g = &mut self.profile["rules"]["groups"][id];
                ensure!(
                    g["rows"].as_array().is_some_and(Vec::is_empty),
                    "请在条件行前声明组"
                );
                let (mode, threshold) = head(tail);
                if mode == "=" {
                    self.declared.insert(format!("json.{id}"));
                    *g = syntax::scalar(threshold)?;
                } else {
                    ensure!(
                        matches!(mode, "all" | "any" | "count" | "score"),
                        "未知条件模式 {mode}"
                    );
                    let n = if threshold.is_empty() {
                        1.
                    } else {
                        self.env
                            .setting(threshold)?
                            .as_f64()
                            .context("阈值须为数值")?
                    };
                    *g = group(mode, n);
                }
            }
            "tighten" | "reduce" => {
                let (when, value) = raw.split_once("=>").context("请使用 条件 => 数值")?;
                let when = self.rule(when.trim())?;
                if command == "tighten" {
                    let limit = self.rule(value.trim())?;
                    self.profile["rules"]["risk"]["tighten"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"when":when,"limit":limit}));
                } else {
                    ensure!(
                        !self.declared.contains("reductions"),
                        "请勿混用 reduce 和 reductions"
                    );
                    self.declared.insert("reduce".into());
                    let pct = self
                        .env
                        .setting(value.trim())?
                        .as_f64()
                        .context("减仓比例须为常量")?;
                    let rows = &mut self.profile["rules"]["reductions"];
                    if rows.is_null() {
                        *rows = json!([])
                    }
                    rows.as_array_mut()
                        .unwrap()
                        .push(json!({"when":when,"pct":pct}));
                }
            }
            id if GROUPS.contains(&id) => {
                ensure!(
                    !self.declared.contains(&format!("json.{id}")),
                    "结构化组不能追加条件行"
                );
                let (lhs, expr) = assignment(&line.text)?;
                let w = head(lhs).1;
                let weight = if w.is_empty() {
                    1.
                } else {
                    self.env.setting(w)?.as_f64().context("权重须为数值")?
                };
                let formula = self.rule(expr)?;
                let rows = self.profile["rules"]["groups"][id]["rows"]
                    .as_array_mut()
                    .unwrap();
                rows.push(json!({"formula":formula,"weight":weight}));
                self.locations
                    .insert(format!("{id}.{}", rows.len()), line.n);
            }
            id if FORMULAS.contains(&id) => {
                let (lhs, expr) = assignment(&line.text)?;
                ensure!(lhs == id, "无效的风控语句");
                self.once(id)?;
                let formula = self.rule(expr)?;
                self.profile["rules"]["risk"][id] = json!(formula);
                self.locations.insert(id.to_owned(), line.n);
            }
            _ => bail!("无法识别的语句 {command}"),
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Compiled> {
        for key in ["strategy", "symbol", "period"] {
            ensure!(self.declared.contains(key), "缺少 {key} 声明")
        }
        self.locations.extend(self.imports.lines());
        if let Err(e) = Library::compile(&self.defs) {
            for cause in e.chain() {
                if let Some(key) = cause.to_string().strip_prefix("指标 ")
                    && let Some(n) = self.locations.get(key)
                {
                    return Err(e).context(format!("第 {n} 行，指标 {key}"));
                }
            }
            return Err(e);
        }
        let p = &mut self.profile;
        p["rules"]["indicator_library"] = serde_json::to_value(&self.defs)?;
        ensure!(
            serde_json::to_vec(p)?.len() <= 262144,
            "编译后策略超过 256 KiB"
        );
        let symbol = p["rules"]["contract"].as_str().unwrap();
        let (plan, _) = profile::compile(p, symbol, &Settings::default()).map_err(|e| {
            let line = e
                .downcast_ref::<super::compiler::RuleField>()
                .and_then(|field| {
                    e.downcast_ref::<super::conditions::TermPosition>()
                        .and_then(|i| self.locations.get(&format!("{}.{}", field.0, i.0)))
                        .or_else(|| self.locations.get(field.0))
                });
            if let Some(n) = line {
                e.context(format!("第 {n} 行"))
            } else {
                e.context("策略执行计划验证失败")
            }
        })?;
        Ok(Compiled {
            profile: self.profile,
            inputs: self.env.inputs,
            inspection: plan.inspect(),
        })
    }
}

pub fn compile(source: &str, catalog: &[Indicator], parameters: &Parameters) -> Result<Compiled> {
    let lines = lines(source)?;
    let params = expand::overrides(parameters)?;
    let mut b = Builder {
        env: Environment::default(),
        imports: Imports::new(catalog),
        defs: vec![],
        profile: defaults(),
        declared: BTreeSet::new(),
        locations: BTreeMap::new(),
    };
    let lines = &lines[1..];
    for line in lines {
        b.declare(line, &params)
            .with_context(|| format!("第 {} 行", line.n))?
    }
    b.env.validate(&params)?;
    // Constants may use inputs and earlier constants. They are not CLI knobs.
    for line in lines {
        let (key, raw) = head(&line.text);
        if key == "const" {
            b.env
                .constant(raw)
                .with_context(|| format!("第 {} 行", line.n))?;
        }
    }
    for line in lines {
        b.define(line)
            .with_context(|| format!("第 {} 行", line.n))?
    }
    for line in lines {
        b.statement(line)
            .with_context(|| format!("第 {} 行", line.n))?
    }
    b.finish()
}
