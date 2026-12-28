//! Condition groups use three-valued evaluation. Unknown data is never a zero score.
use super::{
    Formula, Frames, Group, Mode, State,
    formula::{Binder, Scope},
};
use anyhow::{Context, Result, bail, ensure};

#[derive(Debug)]
pub(super) struct TermPosition(pub usize);
impl std::fmt::Display for TermPosition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "第 {} 项", self.0)
    }
}

#[derive(Debug)]
enum Term {
    Rule(Formula),
    Nested(Conditions),
}

#[derive(Debug)]
pub struct Conditions {
    mode: Mode,
    threshold: f64,
    rows: Vec<(Term, f64)>,
    empty: bool,
}

impl Conditions {
    pub(super) fn bind(
        binder: &mut Binder<'_>,
        group: &Group,
        scope: Scope,
        depth: usize,
    ) -> Result<Self> {
        ensure!(
            depth <= 5 && group.rows.len() <= 12,
            "条件最多五层，每组最多 12 项"
        );
        ensure!(depth == 1 || !group.rows.is_empty(), "子组不能为空");
        binder.terms += group.rows.len();
        ensure!(binder.terms <= 160, "策略条件合计不能超过 160 项");
        ensure!(group.threshold.abs() <= 1e8, "分数阈值超限");
        if group.mode == Mode::Count {
            ensure!(
                group.threshold.fract() == 0.
                    && (1.0..=group.rows.len() as f64).contains(&group.threshold),
                "命中数必须是有效的整数"
            );
        }
        let mut rows = Vec::new();
        for (i, row) in group.rows.iter().enumerate() {
            ensure!((1e-5..=1e6).contains(&row.weight), "权重必须为正数");
            let term = match (&row.formula, &row.group) {
                (Some(s), None) => {
                    Term::Rule(binder.formula(s, scope).context(TermPosition(i + 1))?)
                }
                (None, Some(g)) => Term::Nested(Self::bind(binder, g, scope, depth + 1)?),
                _ => bail!("每项必须且只能有公式或子组"),
            };
            rows.push((term, row.weight));
        }
        Ok(Self {
            mode: group.mode,
            threshold: group.threshold,
            rows,
            empty: scope == Scope::Filter,
        })
    }

    /// Ordered values follow the exact nested rows in the frozen profile.
    pub(crate) fn checks(&self, frames: &impl Frames, state: &State) -> Vec<serde_json::Value> {
        self.rows.iter().map(|(term,_)|match term{
            Term::Rule(f)=>serde_json::json!(f.eval(frames,state)),
            Term::Nested(g)=>serde_json::json!({"passed":g.evaluate(frames,state),"items":g.checks(frames,state)}),
        }).collect()
    }
    pub fn evaluate(&self, frames: &impl Frames, state: &State) -> Option<bool> {
        if self.rows.is_empty() {
            return Some(self.empty);
        }
        let (mut hits, mut sum, mut weights, mut missing) = (0usize, 0., 0., false);
        for (term, w) in &self.rows {
            let value = match term {
                Term::Rule(f) => f.eval(frames, state),
                Term::Nested(g) => g.evaluate(frames, state).map(|v| u8::from(v) as f64),
            };
            if let Some(v) = value {
                hits += usize::from(v != 0.);
                sum += w * v;
                weights += w;
            } else {
                missing = true;
            }
        }
        match self.mode {
            Mode::Any if hits > 0 => Some(true),
            Mode::Count if hits as f64 >= self.threshold => Some(true),
            _ if missing => None,
            Mode::All => Some(hits == self.rows.len()),
            Mode::Score => sum.is_finite().then_some(sum / weights >= self.threshold),
            _ => Some(false),
        }
    }
}
