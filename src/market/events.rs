use crate::{
    domain::valid_name,
    strategy::{EventPolicy, State, Var},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub occurred_at: i64,
    pub visible_at: i64,
    pub source: String,
    pub title: String,
    pub score: f64,
}

impl Event {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.occurred_at >= 0
                && self.visible_at >= self.occurred_at
                && valid_name(&self.source)
                && (1..=240).contains(&self.title.trim().chars().count())
                && self.score.abs() <= 1e6,
            "事件时间、来源、标题或评分无效"
        );
        Ok(())
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct EventCursor {
    next: usize,
    active: VecDeque<(i64, f64)>,
    score: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    matched: Vec<usize>,
}

impl EventCursor {
    /// Advance once in input order. A later publication never changes an earlier decision.
    pub fn advance(
        &mut self,
        policy: Option<&EventPolicy>,
        input: &[Event],
        now: i64,
        state: &mut State,
    ) -> bool {
        let Some(policy) = policy else {
            return true;
        };
        if let Some(tape) = &policy.factors {
            let sample = self.factors(tape, now);
            for (key, value) in [
                (Var::EventAge, sample.event_age),
                (Var::EventScore, sample.event_score),
                (Var::EventCount, sample.event_count),
                (Var::EventRisk, sample.event_risk),
                (Var::EventSurprise, sample.event_surprise),
                (Var::EventConfidence, sample.event_confidence),
            ] {
                if let Some(v) = value {
                    state.set(key, v);
                }
            }
            return !sample.blocked;
        }
        while let Some(e) = input.get(self.next).filter(|e| e.visible_at <= now) {
            self.next += 1;
            if policy.sources.is_empty() || policy.sources.contains(&e.source) {
                self.active.push_back((e.visible_at, e.score));
                self.score += e.score;
            }
        }
        while self
            .active
            .front()
            .is_some_and(|&(t, _)| now - t > policy.max_age_secs as i64)
        {
            self.score -= self.active.pop_front().unwrap().1;
        }
        state.set(Var::EventCount, self.active.len() as f64);
        if let Some(&(t, _)) = self.active.back() {
            state.set(Var::EventAge, (now - t) as f64);
            state.set(Var::EventScore, self.score);
            now - t >= policy.freeze_secs as i64
        } else {
            self.score = 0.;
            !policy.require_fresh
        }
    }
}

#[derive(Serialize, Default, Debug)]
pub struct FactorValues {
    pub event_score: Option<f64>,
    pub event_count: Option<f64>,
    pub event_risk: Option<f64>,
    pub event_age: Option<f64>,
    pub event_confidence: Option<f64>,
    pub event_surprise: Option<f64>,
    pub blocked: bool,
    pub status: &'static str,
}

impl EventCursor {
    /// Input is sorted by first observation, not by date of publication.
    /// Track active rule matches only. Each one can have a different expiry.
    pub fn factors(
        &mut self,
        tape: &crate::strategy::events::FactorTape,
        now: i64,
    ) -> FactorValues {
        if now < tape.from || now >= tape.until {
            return FactorValues {
                blocked: true,
                status: "unavailable",
                ..Default::default()
            };
        }
        while let Some(row) = tape.items.get(self.next).filter(|r| r.seen <= now) {
            if ((now - row.seen) as f64) < row.ttl * 60. {
                self.matched.push(self.next);
            }
            self.next += 1;
        }
        let (mut score, mut weights, mut conf, mut risk) = (Some(0.), 0., 0., 0_f64);
        let (mut age, mut surprise) = (None, None);
        self.matched.retain(|i| {
            let Some(row) = tape.items.get(*i) else {
                return false;
            };
            let minutes = (now - row.seen) as f64 / 60.;
            if minutes >= row.ttl {
                return false;
            }
            risk = risk.max(row.risk);
            if age.is_none_or(|a| a > minutes) {
                age = Some(minutes);
                surprise = row.surprise;
            }
            let decay = if row.half == 0. {
                1.
            } else {
                (-minutes / row.half).exp2()
            };
            score = score
                .zip(row.score)
                .map(|(sum, s)| sum + s * row.weight * row.confidence / 100. * decay);
            weights += row.weight;
            conf += row.weight * row.confidence;
            true
        });
        let total = if weights > 0. { weights } else { 1. };
        let base = if tape.base > 0. { tape.base } else { total };
        FactorValues {
            event_count: Some(self.matched.len() as f64),
            event_age: age,
            event_surprise: surprise,
            event_score: score.map(|v| (v / base).clamp(-100., 100.)),
            event_confidence: Some(conf / total),
            event_risk: Some(risk),
            blocked: score.is_none() || risk >= tape.halt,
            status: if score.is_none() {
                "incomplete"
            } else if risk >= tape.halt {
                "risk"
            } else {
                "ok"
            },
        }
    }
}
