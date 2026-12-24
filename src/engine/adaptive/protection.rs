use super::super::{Position, Reason};
use crate::{domain::Side, strategy::Adaptive};
use serde::{Deserialize, Serialize};

/// Carried from an accepted signal to the first actual receipt.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub atr: f64,
    pub price: f64,
    pub goal: Option<f64>,
    pub reduced: bool,
    pub reserve: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Protection {
    pub opened: i64,
    pub atr: f64,
    pub reserve: bool,
    pub funding_per_unit: f64,
    pub target_distance: Option<f64>,
    goal: Option<f64>,
    peak: f64,
    last_slot: Option<i64>,
    previous_bad: Option<i64>,
    danger: bool,
    rescue: bool,
    stage: usize,
    weak: bool,
    armed: bool,
    tail: bool,
}
impl From<Intent> for Protection {
    fn from(i: Intent) -> Self {
        Self {
            atr: i.atr,
            goal: i.goal,
            reserve: i.reserve,
            ..Default::default()
        }
    }
}
impl Protection {
    // Percentages refer to all filled entry lots. An earlier reduction is
    // always deducted, even if its receipt arrived in several pieces.
    fn cut(&mut self, held: i64, pct: f64, why: Reason) -> Option<(Reason, i64)> {
        self.reserve = false;
        let sold = self.opened - held;
        let qty = ((self.opened as f64 * pct / 100. + 1e-9).floor() as i64 - sold).min(held);
        (qty > 0).then_some((why, qty))
    }
}

pub(in crate::engine) struct Mark {
    pub side: Side,
    pub now: i64,
    pub period: i64,
    pub price: f64,
    pub trend: f64,
    pub fee: f64,
    pub can_reduce: bool,
}
impl Mark {
    pub fn exit(self, p: &mut Position, c: &Adaptive) -> Option<(Reason, i64)> {
        let d = self.side.sign();
        let gain = (self.price - p.avg) * d;
        let a = p.protection.as_mut()?;
        let net = 100. * (gain - (p.avg + self.price) * self.fee - a.funding_per_unit) / p.avg;
        let held = p.lots;
        let age = self.now - p.opened_at;
        let hit = p.target.is_some_and(|price| (self.price - price) * d >= 0.);
        a.peak = a.peak.max(net);
        if (a.tail || a.armed) && net <= 0.03_f64.max(a.peak - c.trail) {
            return Some((Reason::Trail, held));
        }
        if (a.danger && net >= 0.25) || a.goal.is_some_and(|goal| net >= goal) {
            return Some((Reason::NetTarget, held));
        }
        if hit && !a.tail {
            if c.tail
                && self.can_reduce
                && net > c.trail
                && let Some(cut) = a.cut(held, 75., Reason::Tail)
            {
                a.tail = true;
                return Some(cut);
            }
            return Some((Reason::Target, held));
        }
        let slot = (self.now - 1) / self.period;
        if let Some(threshold) = c.recovery
            && age >= self.period
            && a.last_slot != Some(slot)
        {
            a.last_slot = Some(slot);
            let distance = (p.avg - p.stop?).abs().max(0.1 * a.atr);
            let adverse = (-gain).max(0.) / distance;
            let score = (0.7 * adverse + 0.3 * (-d * self.trend).max(0.)).min(1.);
            if net < -0.35 && score >= threshold {
                if a.previous_bad == Some(slot - 1) {
                    a.danger = true;
                }
                a.previous_bad = Some(slot);
            }
        }
        if let Some(levels) = c.reductions {
            a.rescue |= net <= -1.;
            if a.rescue && !a.armed && !a.tail && self.can_reduce {
                let stage = [-0.5, -0.25, 0.04]
                    .iter()
                    .take_while(|&&threshold| net >= threshold)
                    .count();
                if stage > a.stage {
                    a.stage = stage;
                    if let Some(cut) = a.cut(held, levels[stage - 1], Reason::Recovery) {
                        return Some(cut);
                    }
                }
            }
        }
        a.weak |= c.weak && age >= 1800 && a.peak <= 0.05 && net <= -0.5;
        if a.weak && !a.armed && net >= 0.24 && self.can_reduce {
            a.armed = true;
            return a.cut(held, 25., Reason::Weak);
        }
        None
    }
}
