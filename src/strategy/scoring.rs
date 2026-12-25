//! Score components read the same incremental indicator nodes as formula rules.
//! Score mappings are bound once. A missing input with positive weight blocks the layer.
use super::{
    Clock, Formula, Frames, State, Timing, Var,
    formula::{Binder, Scope},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scores {
    pub direction: Option<Layer>,
    pub regime: Option<Layer>,
    pub atr: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub upper: f64,
    pub lower: f64,
    pub components: Vec<Component>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub name: String,
    pub output: String,
    pub weight: f64,
    /// Period in seconds and within-component weight.
    pub periods: Vec<(u32, f64)>,
    pub mapping: Mapping,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mapping {
    Function { expression: String, bounded: bool },
    Linear { points: Vec<(f64, f64)> },
    Bands { base: f64, cuts: Vec<(f64, f64)> },
}

#[derive(Debug)]
struct Item {
    slot: usize,
    clocks: Vec<(Clock, f64)>,
    function: Option<Formula>,
}
#[derive(Debug)]
pub struct ScorePlan {
    atr: Option<(Clock, usize)>,
    direction: Vec<Item>,
    regime: Vec<Item>,
}
fn sample(b: &mut Binder<'_>, period: u32, slot: usize) -> Result<Clock> {
    ensure!(
        (60..=604800).contains(&period) && period.is_multiple_of(60),
        "评分周期无效"
    );
    b.required_secs = b
        .required_secs
        .max(period as usize * b.lib.warmup_for(slot));
    if period == b.config.period_secs {
        return Ok(Clock::Current);
    }
    let idx = b.period(period)?;
    Ok(if b.config.timing == Timing::Intrabar {
        Clock::Sample(idx)
    } else {
        Clock::Higher(idx)
    })
}
fn validate_points(points: &[(f64, f64)]) -> Result<()> {
    ensure!(
        points.len() <= 128
            && points.windows(2).all(|p| p[0].0 < p[1].0)
            && points
                .iter()
                .all(|(x, y)| x.is_finite() && (-100.0..=100.0).contains(y)),
        "评分坐标须升序，分值须在 ±100 以内"
    );
    Ok(())
}
impl Layer {
    fn compile(&self, b: &mut Binder<'_>) -> Result<Vec<Item>> {
        ensure!(
            self.upper.is_finite() && self.lower.is_finite() && self.upper > self.lower,
            "评分门槛无效"
        );
        ensure!(
            (1..=64).contains(&self.components.len())
                && self.components.iter().any(|c| c.weight > 0.),
            "评分层需要至少一个有效因子"
        );
        let mut items = Vec::new();
        for c in &self.components {
            ensure!(
                (0.0..=100.0).contains(&c.weight) && crate::domain::valid_name(&c.name),
                "评分名称或权重无效"
            );
            let slot = b.lib.slot(&c.output)?;
            ensure!(
                (1..=8).contains(&c.periods.len())
                    && c.periods.iter().all(|(_, w)| (0.0..=10000.).contains(w)),
                "评分采样权重无效"
            );
            let sum = c.periods.iter().map(|(_, w)| w).sum::<f64>();
            ensure!(sum > 0., "采样周期权重不能全部为 0");
            let mut clocks = vec![];
            for &(p, w) in &c.periods {
                if w > 0. {
                    clocks.push((sample(b, p, slot)?, w));
                }
            }
            let function = match &c.mapping {
                Mapping::Function { expression, .. } => Some(
                    b.formula(expression, Scope::Score)
                        .with_context(|| format!("评分公式 {}", c.name))?,
                ),
                Mapping::Linear { points } => {
                    ensure!(points.len() >= 2, "线性评分至少需要两个点");
                    validate_points(points)?;
                    None
                }
                Mapping::Bands { base, cuts } => {
                    ensure!((-100.0..=100.0).contains(base), "分段基础分无效");
                    validate_points(cuts)?;
                    None
                }
            };
            items.push(Item {
                slot,
                clocks,
                function,
            });
        }
        Ok(items)
    }
    fn evaluate(&self, items: &[Item], frames: &impl Frames) -> Option<(f64, f64)> {
        let (mut weighted, mut weight) = (0., 0.);
        for (c, item) in self.components.iter().zip(items) {
            if c.weight == 0. {
                continue;
            }
            let (mut sum, mut total) = (0., 0.);
            for &(clock, w) in &item.clocks {
                let x = frames.value(clock, item.slot)?;
                let y = match &c.mapping {
                    Mapping::Function { bounded, .. } => {
                        let mut state = State::default();
                        state.set(Var::X, x);
                        let raw = item.function.as_ref()?.eval(frames, &state)?;
                        if *bounded {
                            raw.clamp(-100., 100.)
                        } else {
                            raw
                        }
                    }
                    Mapping::Linear { points } => interpolate(points, x),
                    Mapping::Bands { base, cuts } => {
                        match cuts.partition_point(|(min, _)| *min <= x) {
                            0 => *base,
                            i => cuts[i - 1].1,
                        }
                    }
                };
                sum += y * w;
                total += w;
            }
            weighted += c.weight * (sum / total);
            weight += c.weight;
        }
        let score = weighted / weight;
        let side = if score >= self.upper {
            1.
        } else if score <= self.lower {
            -1.
        } else {
            0.
        };
        score.is_finite().then_some((score, side))
    }
}
fn interpolate(points: &[(f64, f64)], value: f64) -> f64 {
    let right = points.partition_point(|(x, _)| *x <= value);
    if right == 0 {
        return points[0].1;
    }
    let (x, y) = points[right - 1];
    if right == points.len() {
        return y;
    }
    let (next, target) = points[right];
    y + (target - y) * (value - x) / (next - x)
}
impl Scores {
    pub(super) fn compile(&self, b: &mut Binder<'_>) -> Result<ScorePlan> {
        ensure!(
            self.direction.is_some() || self.regime.is_some() || self.atr.is_some(),
            "评分组件为空"
        );
        let atr = self
            .atr
            .as_ref()
            .map(|id| -> Result<_> {
                let slot = b.lib.slot(id)?;
                Ok((sample(b, 300, slot)?, slot))
            })
            .transpose()?;
        Ok(ScorePlan {
            atr,
            direction: self
                .direction
                .as_ref()
                .map(|layer| layer.compile(b))
                .transpose()?
                .unwrap_or_default(),
            regime: self
                .regime
                .as_ref()
                .map(|r| r.compile(b))
                .transpose()?
                .unwrap_or_default(),
        })
    }
    pub fn read(&self, plan: &ScorePlan, frames: &impl Frames, state: &mut State) -> bool {
        if let Some((clock, slot)) = plan.atr
            && let Some(v) = frames.value(clock, slot)
        {
            state.set(Var::AtrPct, v);
        }
        if let Some(layer) = &self.regime {
            let Some((score, side)) = layer.evaluate(&plan.regime, frames) else {
                return false;
            };
            state.set(Var::RegimeScore, score);
            state.set(Var::Trend, side);
        }
        if let Some(layer) = &self.direction {
            let Some((score, side)) = layer.evaluate(&plan.direction, frames) else {
                return false;
            };
            state.set(Var::DirectionScore, score);
            state.set(Var::Direction, side);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linear_clips_at_both_endpoints() {
        let p = [(-1., -50.), (2., 70.), (5., 100.)];
        assert_eq!(interpolate(&p, -2.), -50.);
        assert_eq!(interpolate(&p, 0.), -10.);
        assert_eq!(interpolate(&p, 2.), 70.);
        assert_eq!(interpolate(&p, 8.), 100.);
    }
}
