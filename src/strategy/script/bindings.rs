//! A "use" imports a dependency closure, with optional local output names.
//! Only identifiers are renamed. Matching a substring or a function name would
//! silently change a formula, in particular for outputs such as "atr14".
use super::{
    Environment, Indicator, Pane,
    syntax::{head, ident, title},
};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

struct Binding {
    local: String,
    title: Option<String>,
    pane: Option<Pane>,
    line: usize,
}
pub(super) struct Imports<'a> {
    catalog: BTreeMap<String, &'a Indicator>,
    bindings: BTreeMap<String, Binding>,
    emitted: BTreeSet<String>,
}

fn rewrite(s: &str, mut bind: impl FnMut(&str) -> Option<String>) -> String {
    let mut result = String::with_capacity(s.len());
    let mut left = s;
    while !left.is_empty() {
        let n = left
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if n == 0 {
            let c = left.chars().next().unwrap();
            result.push(c);
            left = &left[c.len_utf8()..];
            continue;
        }
        let (id, tail) = left.split_at(n);
        if id.as_bytes()[0].is_ascii_alphabetic()
            && !tail.trim_start().starts_with('(')
            && let Some(replacement) = bind(id)
        {
            result.push_str(&replacement)
        } else {
            result.push_str(id)
        }
        left = tail;
    }
    result
}

impl<'a> Imports<'a> {
    pub fn new(defs: &'a [Indicator]) -> Self {
        Self {
            catalog: defs
                .iter()
                .map(|d| (d.id.to_ascii_uppercase(), d))
                .collect(),
            bindings: BTreeMap::new(),
            emitted: BTreeSet::new(),
        }
    }
    pub fn declare(&mut self, raw: &str, env: &mut Environment, n: usize) -> Result<()> {
        let (id, rest) = head(raw);
        let key = ident(id)?;
        let row = self
            .catalog
            .get(&key)
            .with_context(|| format!("因子库中没有输出 {id}"))?;
        let (local, rest) = if let Some(tail) = rest.strip_prefix("as ") {
            head(tail.trim())
        } else {
            (row.id.as_str(), rest)
        };
        env.register(local)?;
        let (pane, rest) = match head(rest) {
            ("price", name) => (Some(Pane::Price), name),
            ("separate", name) => (Some(Pane::Separate), name),
            _ => (None, rest),
        };
        let label = if rest.is_empty() {
            None
        } else {
            Some(title(rest, local)?)
        };
        let binding = Binding {
            local: local.to_owned(),
            title: label,
            pane,
            line: n,
        };
        ensure!(
            self.bindings.insert(key, binding).is_none(),
            "重复导入 {id}"
        );
        Ok(())
    }
    pub fn emit(
        &mut self,
        id: &str,
        env: &mut Environment,
        defs: &mut Vec<Indicator>,
    ) -> Result<()> {
        self.visit(&id.to_ascii_uppercase(), env, defs, &mut BTreeSet::new())
    }
    fn visit(
        &mut self,
        key: &str,
        env: &mut Environment,
        defs: &mut Vec<Indicator>,
        seen: &mut BTreeSet<String>,
    ) -> Result<()> {
        if self.emitted.contains(key) {
            return Ok(());
        }
        ensure!(
            seen.insert(key.to_owned()) && seen.len() <= 128,
            "因子库存在循环依赖或依赖过深 {key}"
        );
        let mut row = (*self.catalog[key]).clone();
        let mut deps = Vec::new();
        row.expression = rewrite(&row.expression, |token| {
            let id = token.to_ascii_uppercase();
            if !self.catalog.contains_key(&id) {
                return None;
            }
            let local = self.bindings.get(&id).map(|b| b.local.clone());
            deps.push(id);
            local.filter(|s| !s.eq_ignore_ascii_case(token))
        });
        for dep in deps {
            self.visit(&dep, env, defs, seen)?
        }
        if let Some(binding) = self.bindings.get(key) {
            row.id.clone_from(&binding.local);
            if let Some(name) = &binding.title {
                row.name.clone_from(name)
            }
            if let Some(pane) = binding.pane {
                row.pane = pane
            }
        } else {
            env.register(&row.id).with_context(|| {
                format!(
                    "公共因子依赖 {} 与局部声明冲突，请显式使用 use … as 名称",
                    row.id
                )
            })?;
        }
        seen.remove(key);
        self.emitted.insert(key.to_owned());
        defs.push(row);
        Ok(())
    }
    pub fn lines(&self) -> impl Iterator<Item = (String, usize)> + '_ {
        self.bindings
            .values()
            .map(|b| (b.local.to_ascii_uppercase(), b.line))
    }
}

/// Recover exact pinned imports without relying on an indicator's display name.
/// Edited or unmatched formulas remain explicit local declarations.
pub fn matched<'a>(
    local: &[Indicator],
    catalog: &'a [Indicator],
) -> BTreeMap<String, &'a Indicator> {
    let mut aliases = BTreeMap::<String, String>::new();
    let mut result = BTreeMap::new();
    let ids = catalog
        .iter()
        .map(|i| i.id.to_ascii_uppercase())
        .collect::<BTreeSet<_>>();
    // A change of alias cannot change the operators, functions or literals.
    // Narrow candidates by that immutable syntax before checking every binding.
    let shape = |source: &str| rewrite(source, |_| Some("@".to_owned()));
    let mut candidates = BTreeMap::<_, Vec<&Indicator>>::new();
    for row in catalog {
        candidates
            .entry(shape(&row.expression))
            .or_default()
            .push(row);
    }
    let lookup = local
        .iter()
        .filter_map(|item| {
            candidates
                .get(&shape(&item.expression))
                .map(|opts| (item, opts))
        })
        .collect::<Vec<_>>();
    for _ in 0..local.len().min(128) {
        let mut changed = false;
        for &(item, opts) in &lookup {
            if result.contains_key(&item.id) {
                continue;
            }
            let mut best = None;
            for &row in opts {
                if aliases.contains_key(&row.id.to_ascii_uppercase()) {
                    continue;
                }
                let mut resolved = true;
                let expr = rewrite(&row.expression, |token| {
                    let key = token.to_ascii_uppercase();
                    if !ids.contains(&key) {
                        return None;
                    }
                    if let Some(local) = aliases.get(&key) {
                        return Some(local.clone());
                    }
                    resolved = false;
                    None
                });
                if resolved && expr == item.expression {
                    let rank = (
                        item.id.eq_ignore_ascii_case(&row.id),
                        item.name == row.name,
                        item.pane == row.pane,
                    );
                    if best.is_none_or(|(score, _)| rank > score) {
                        best = Some((rank, row))
                    }
                }
            }
            if let Some((_, row)) = best {
                result.insert(item.id.clone(), row);
                aliases.insert(row.id.to_ascii_uppercase(), item.id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    result
}
