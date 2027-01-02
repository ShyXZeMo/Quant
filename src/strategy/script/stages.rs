//! Typed modules and ordered actions. They are lowered to the same bounded
//! programs as the visual editor. No host objects or late-bound code.
use super::{
    Builder, MODULES, TOP,
    syntax::{assignment, head, ident, scalar, title},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fmt::Write;

const ACTIONS: [(&str, &str); 9] = [
    ("target", "projection.reference.target"),
    ("quote", "projection.reference.quote"),
    ("candle", "projection.reference.candle"),
    ("screen", "components.screen.rules"),
    ("sizing", "components.sizing"),
    ("protect", "components.protection"),
    ("train", "projection.training_rules"),
    ("entry", "projection.entry_rules"),
    ("pullback", "projection.pullback_rules"),
];

fn branch(path: &str) -> Result<Vec<&str>> {
    let mut keys: Vec<_> = path.split('.').collect();
    ensure!(keys.len() <= 12 && path.len() <= 192 && keys.iter().all(|k|
        !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
        "无效模块路径 {path}");
    if MODULES.contains(&keys[0]) {
        keys.insert(0, "rules");
    } else {
        ensure!(TOP.contains(&keys[0]), "未知模块 {path}");
    }
    Ok(keys)
}

// An action name can contain spaces and the word "when".
fn action_head(raw: &str) -> Result<(&str, &str)> {
    if raw.starts_with('"') {
        let mut reader = serde_json::Deserializer::from_str(raw).into_iter::<String>();
        reader.next().context("缺少规则名称")??;
        let (label, tail) = raw.split_at(reader.byte_offset());
        Ok((label, tail.trim()))
    } else {
        Ok(head(raw))
    }
}

fn actions(s: &str) -> Result<Vec<&str>> {
    let (mut start, mut depth) = (0, 0usize);
    let mut parts = vec![];
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1).context("动作括号不匹配")?,
            ',' if depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    ensure!(
        depth == 0 && parts.len() < 16,
        "每条规则最多 16 个动作，请检查括号"
    );
    parts.push(s[start..].trim());
    Ok(parts)
}

impl Builder<'_> {
    pub(super) fn module(&mut self, raw: &str) -> Result<()> {
        let (key, value) = assignment(raw)?;
        let keys = branch(key)?;
        self.once(key)?;
        ensure!(
            keys[0] != "rules" || keys[1] != "reductions" || !self.declared.contains("reduce"),
            "请勿重复定义减仓模块"
        );
        let mut obj = &mut self.profile;
        for name in &keys[..keys.len() - 1] {
            obj = obj
                .as_object_mut()
                .context("模块父级不是对象")?
                .entry(*name)
                .or_insert_with(|| json!({}));
        }
        let obj = obj.as_object_mut().context("模块父级不是对象")?;
        let name = keys.last().unwrap();
        ensure!(
            !obj.contains_key(*name),
            "模块 {key} 已配置，不能覆盖已有定义"
        );
        obj.insert((*name).into(), scalar(value)?);
        Ok(())
    }

    // Only bind numeric or boolean leaves of an already declared module.
    pub(super) fn bind(&mut self, raw: &str) -> Result<()> {
        let (key, expr) = assignment(raw)?;
        self.once(&format!("bind.{key}"))?;
        let pointer = format!("/{}", branch(key)?.join("/"));
        let field = self
            .profile
            .pointer_mut(&pointer)
            .with_context(|| format!("请先定义模块字段 {key}"))?;
        let value = self.env.setting(expr)?;
        ensure!(
            field.is_number() && value.is_number() || field.is_boolean() && value.is_boolean(),
            "bind 只允许同类型数值或布尔字段 {key}"
        );
        *field = value;
        Ok(())
    }

    pub(super) fn action(&mut self, raw: &str, line: usize) -> Result<()> {
        let (phase, tail) = head(raw);
        let (_, path) = ACTIONS.iter().find(|(kind, _)| *kind == phase).context(
            "on 阶段应为 screen、train、target、quote、candle、sizing、entry、pullback 或 protect",
        )?;
        let fixed = matches!(phase, "entry" | "pullback");
        let path = if self.declared.contains("archive") {
            ensure!(fixed, "归档指令只能调整 entry 和 pullback 阶段");
            path.replace("projection.", "execution_modules.")
        } else {
            path.to_string()
        };
        let (label, tail) = action_head(tail)?;
        let name = if label.starts_with('"') {
            title(label, "")?
        } else {
            label.to_owned()
        };
        ensure!(crate::domain::valid_name(&name), "请给出有效的规则名");
        let (keyword, tail) = head(tail);
        ensure!(
            keyword == "when",
            "请使用 on 阶段 名称 when 条件 => 变量 = 表达式"
        );
        let (when, writes) = tail.split_once("=>").context("缺少 => 动作")?;
        let when = self.env.expression(when.trim(), false, &mut vec![])?;
        let mut set = serde_json::Map::new();
        let mut compute = serde_json::Map::new();
        let writes = if fixed && writes.trim() == "tag" {
            vec![]
        } else {
            actions(writes)?
        };
        for item in writes {
            let (lhs, expr) = assignment(item)?;
            let explicit = lhs.ends_with(':');
            ensure!(!explicit || fixed, "仅分仓动作需要 := 显式指定公式");
            let target = lhs.strip_suffix(':').unwrap_or(lhs).trim_end();
            ident(target)?;
            ensure!(
                !set.contains_key(target) && !compute.contains_key(target),
                "重复写入 {target}"
            );
            if fixed
                && !explicit
                && let Ok(n) = self.env.setting(expr)
            {
                ensure!(n.is_number(), "请输入数值或分仓公式");
                let n = if target.ends_with("_lots")
                    && n.as_f64()
                        .is_some_and(|v| v.fract() == 0. && (0.0..=u32::MAX as f64).contains(&v))
                {
                    json!(n.as_f64().unwrap() as u32)
                } else {
                    n
                };
                set.insert(target.into(), n);
            } else {
                let value = json!(self.env.expression(expr, false, &mut vec![])?);
                if fixed {
                    compute.insert(target.to_owned(), value);
                } else {
                    set.insert(target.to_owned(), value);
                }
            }
        }
        let mut dest = &mut self.profile;
        for k in branch(&path)? {
            dest = dest
                .as_object_mut()
                .context("规则的父模块不是对象")?
                .entry(k)
                .or_insert_with(|| json!({}));
        }
        let key = format!("on.{path}");
        if self.declared.insert(key) {
            ensure!(
                dest.as_object().is_some_and(|o| o.is_empty()),
                "不能同时定义 module {path} 和 on {phase}"
            );
            *dest = json!([]);
        }
        let list = dest.as_array_mut().context("阶段不是规则列表")?;
        ensure!(list.len() < 64, "同一阶段最多 64 条规则");
        let key = if fixed { "tag" } else { "name" };
        let mut row = json!({(key):name,"when":when,"set":set});
        if !compute.is_empty() {
            row["compute"] = Value::Object(compute);
        }
        list.push(row);
        self.locations.insert(format!("on:{name}"), line);
        Ok(())
    }
}

fn write_action(out: &mut String, phase: &str, rule: &Value) -> Result<()> {
    let fixed = matches!(phase, "entry" | "pullback");
    let name = &rule[if fixed { "tag" } else { "name" }];
    let when = rule["when"].as_str().context("缺少规则条件")?;
    let mut pieces = Vec::new();
    let empty = serde_json::Map::new();
    let writes = if fixed && rule.get("set").is_none() {
        &empty
    } else {
        rule["set"].as_object().context("缺少规则动作")?
    };
    for (key, v) in writes {
        if fixed && v.is_null() {
            continue;
        }
        let expression = if fixed {
            v.to_string()
        } else {
            v.as_str().context("动作必须是公式")?.to_owned()
        };
        pieces.push(format!("{key} = {expression}"));
    }
    if let Some(fields) = rule["compute"].as_object() {
        for (key, v) in fields {
            let expression = v.as_str().context("分仓公式须为文本")?;
            pieces.push(format!("{key} := {expression}"));
        }
    }
    if fixed && pieces.is_empty() {
        pieces.push("tag".into());
    }
    ensure!(!pieces.is_empty(), "规则没有动作");
    writeln!(
        out,
        "on {phase} {name} when {when} => {}",
        pieces.join(", ")
    )?;
    Ok(())
}

// Emit editable lines for stage programs, preserving the order of all writes.
// Empty, nullable or extended rows are retained as structured modules.
pub(super) fn write_module(
    out: &mut String,
    path: &str,
    value: &Value,
    archive: bool,
) -> Result<()> {
    let canonical = if archive {
        path.replace("execution_modules.", "projection.")
    } else {
        path.to_owned()
    };
    if let Some((phase, _)) = ACTIONS.iter().find(|(_, p)| *p == canonical)
        && let Some(rows) = value.as_array().filter(|a| !a.is_empty())
    {
        let mut code = String::new();
        if rows
            .iter()
            .all(|r| write_action(&mut code, phase, r).is_ok())
        {
            out.push_str(&code);
            return Ok(());
        }
    }
    if matches!(
        path,
        "components"
            | "components.screen"
            | "projection"
            | "projection.reference"
            | "execution_modules"
    ) && let Some(obj) = value.as_object().filter(|o| !o.is_empty())
    {
        for (k, v) in obj {
            write_module(out, &format!("{path}.{k}"), v, archive)?;
        }
    } else {
        writeln!(out, "module {path} = {value}")?;
    }
    Ok(())
}
