//! Stage decisions are venue-independent. The clock, fill receipts and settled
//! funding come from the caller. Future reductions are never passed to sizing.
use crate::strategy::layers::{Choices, Policy, Rules};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub(crate) mod balance;
pub(crate) mod path;
pub(crate) mod stream;
mod target;
pub(crate) mod volume;
pub(crate) use target::{NetPosition, Passive};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub id: i64,
    pub at: f64,
    pub side: i8,
    pub quote: f64,
    pub mark: f64,
    pub atr: f64,
    pub features: BTreeMap<String, f64>,
}

impl Entry {
    pub fn signal(
        &self,
        at: f64,
        cash: f64,
        plan: Option<&Plan>,
        reason: Option<&str>,
    ) -> crate::engine::Signal {
        use crate::{domain::Side, engine::Signal};
        use serde_json::json;
        Signal {
            ts: self.at as i64,
            visible_at: at.ceil() as i64,
            side: if self.side > 0 {
                Side::Long
            } else {
                Side::Short
            },
            allowed: reason.is_none(),
            estimate: None,
            evidence: Some(
                json!({"source":"calibrated","id":self.id,"price":self.quote,"mark":self.mark,"atr":self.atr,"equity":cash,
                    "features":self.features,"reason":reason.unwrap_or("校准信号通过"),
                    "order":plan.map(|p|json!({"lots":p.first,"plan_lots":p.lots,"risk_budget":p.budget,"tags":p.choices.tags}))}),
            ),
        }
    }

    pub fn validate(&self, cfg: &Policy) -> Result<()> {
        let fields = &cfg.calibrated.inputs;
        ensure!(
            matches!(self.side, -1 | 1)
                && self.at > 0.
                && [self.quote, self.mark]
                    .into_iter()
                    .all(|n| (1e-12..=1e12).contains(&n))
                && (0.0..=1e12).contains(&self.atr)
                && fields.len() == self.features.len()
                && fields.iter().all(|k| self
                    .features
                    .get(k)
                    .is_some_and(|n| n.is_finite() && n.abs() <= 1e12)),
            "校准指令 {} 的时点、方向、价格或特征无效",
            self.id
        );
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Decisions<'a> {
    pub cfg: &'a Policy,
    pub sizing: crate::strategy::layers::Sizing,
    pub rules: std::sync::Arc<Rules>,
    room: Option<stream::Room>,
    pub risk_only: bool,
    // Live-only. Do not infer the age of a signal from the later trade
    // confirming it. An old pulse can leave the model's watch list later.
    pub pulse_after_ms: Option<i64>,
    pub admission_after_ms: Option<i64>,
    pub fee: f64,
    pub margin: f64,
    pub lot: f64,
    pub spread: f64,
    pub slippage: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Plan {
    pub lots: i64,
    pub first: i64,
    // A downward-rounded first fill does not identify its reference lot
    // count. Keep it only where the conversion would otherwise lose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_units: Option<i64>,
    pub budget: f64,
    pub choices: Choices,
}

pub(crate) struct Reserve {
    pub mark: f64,
    pub quote: f64,
    pub stop: f64,
    pub equity: f64,
    pub held_lots: i64,
    pub value: f64,
    pub pilot_price: f64,
    pub funding: f64,
}

pub(crate) fn outward(price: f64, side: f64, tick: f64) -> f64 {
    let units = price / tick;
    tick * if side > 0. {
        (units - 1e-8).ceil()
    } else {
        (units + 1e-8).floor()
    }
}
fn lots(v: f64) -> i64 {
    (v + 1e-9).floor().max(0.) as i64
}

impl<'a> Decisions<'a> {
    pub fn entry_blocked(&self, e: &Entry) -> bool {
        self.risk_only
            || self
                .pulse_after_ms
                .is_some_and(|at| e.id.saturating_mul(1000) <= at)
            || self
                .admission_after_ms
                .is_some_and(|at| (e.at * 1000.).round() as i64 <= at)
    }
    pub fn new(cfg: &'a Policy) -> Result<Self> {
        Self::build(cfg, true)
    }
    pub fn streaming(cfg: &'a Policy) -> Result<Self> {
        Self::build(cfg, false)
    }
    fn build(cfg: &'a Policy, replay: bool) -> Result<Self> {
        let costs = &cfg.costs.simulation;
        Ok(Self {
            cfg,
            sizing: cfg.sizing()?,
            rules: cfg.compile_for(replay)?.into(),
            room: None,
            risk_only: false,
            pulse_after_ms: None,
            admission_after_ms: None,
            lot: cfg.context.lot_size,
            fee: costs.fee_bps * 1e-4,
            margin: 1. / f64::from(cfg.context.leverage),
            spread: costs.spread_bps * 0.5e-4,
            slippage: costs.slippage_bps * 1e-4,
        })
    }
    pub fn execution_price(&self, mid: f64, d: f64) -> f64 {
        outward(
            mid * (1. + d * self.spread) * (1. + d * self.slippage),
            d,
            self.cfg.context.tick_size,
        )
    }

    fn capacity(&self, equity: f64, used: f64) -> f64 {
        if let Some(room) = self.room {
            // This is the total ceiling for this leg. Existing cost is
            // deducted once, in addition(), after the shared ceiling.
            let free = (room.equity - room.margin).max(0.);
            return (self.sizing.cap.unwrap_or(f64::INFINITY) - room.occupied)
                .max(0.)
                .min(free / (self.margin + self.fee * (2. + self.margin)));
        }
        let free = equity.min(equity - used).max(0.);
        self.sizing
            .cap
            .unwrap_or(f64::INFINITY)
            .min(free / self.margin)
            .min(free / (self.margin + self.fee * (2. + self.margin)))
    }

    pub fn pilot(&self, e: &Entry, equity: f64, age: f64) -> Result<Option<Plan>> {
        let choices = self.rules.entry(
            self.cfg,
            f64::from(e.side),
            age,
            e.atr,
            &e.features,
            [
                self.cfg.costs.simulation.capital,
                equity,
                f64::from(self.cfg.context.leverage),
                self.lot,
                e.quote,
                e.mark,
                self.sizing.factor,
            ],
        )?;
        let a = &self.cfg.allocation;
        let r = &self.cfg.risk;
        let hi = self
            .room
            .map_or(e.quote.max(e.mark), |s| s.price.max(e.quote).max(e.mark))
            * (1. + r.price_pad);
        let batch = self.lot * self.sizing.factor;
        // A bounded plan keeps the original planning ceiling. With no
        // notional ceiling only current collateral net of fees is available.
        let cap = self.sizing.cap.unwrap_or_else(|| self.capacity(equity, 0.));
        let available = lots(cap / hi / batch);
        ensure!(
            available <= 1_000_000_000_000 && self.sizing.lots(available) <= 1_000_000_000_000,
            "名义金额超过可表示的手数"
        );
        let total = ((available as f64 * choices.plan_share + 1e-8).floor() as i64).min(available);
        let budget = self.room.map_or_else(
            || self.sizing.budget.min(equity * a.risk_pct * 0.01),
            |s| s.budget,
        );
        // The venue stop is not visible until the independent entry is filled.
        let distance = (r.stop_atr * e.atr).clamp(hi * r.stop_min, hi * r.stop_max);
        let exit = (hi + distance) * (1. + self.spread) * (1. + self.slippage)
            + self.cfg.context.tick_size;
        let risk = exit - hi + self.fee * (exit + hi) + r.pilot_buffer * hi;
        let within_budget = if let Some(room) = self.room {
            let per_unit = risk.max(room.entry_risk).max(r.min_loss_per_unit);
            lots((budget - room.risk) / (per_unit * batch))
        } else {
            lots(budget / (risk * batch))
        };
        if within_budget == 0 || total == 0 {
            return Ok(None);
        }
        let mut first = lots(total as f64 * (a.pilot * 0.01))
            .max(1)
            .min(lots(within_budget as f64 * a.pilot_risk_share).max(1))
            .min(i64::from(choices.pilot_lots))
            .min(total);
        if let Some(s) = self.room {
            first = first.min(lots(self.capacity(equity, 0.) / (s.limit.max(hi) * batch)));
        }
        let first_units = (self.sizing.factor.fract() != 0.).then_some(first);
        let first = self.sizing.lots(first);
        if first == 0
            || first as f64 * hi * self.lot
                > self.capacity(equity, 0.) + if self.room.is_some() { 1e-8 } else { 0. }
        {
            return Ok(None);
        }
        Ok(Some(Plan {
            lots: self.sizing.lots(total),
            first,
            first_units,
            budget,
            choices,
        }))
    }

    /// Re-budget at the observed price. Never multiply the original allowance by
    /// the number of stages. The second distance is measured from the first fill.
    pub fn addition(&self, plan: &Plan, e: &Entry, q: &Reserve, deep: bool) -> i64 {
        let d = f64::from(e.side);
        let r = &self.cfg.risk;
        let market = q.mark;
        if (market / q.quote - 1.).abs() >= r.max_basis
            || (d * (market - q.stop)).min(d * (q.quote - q.stop))
                < (r.min_stop_gap * q.pilot_price).max(r.min_atr_gap * e.atr)
        {
            return 0;
        }
        let qty = q.held_lots as f64 * self.lot;
        let equity = q.equity - q.value * self.fee - q.funding + d * (qty * market - q.value);
        let available = self.capacity(equity, qty * market * (self.margin + self.fee));
        let batch = self.lot * self.sizing.factor;
        let hi = q.quote.max(market) * (1. + r.room_pad);
        let room = if let Some(s) = self.room {
            lots((available - q.value.max(qty * market)) / (s.limit.max(hi) * batch))
        } else {
            lots((available - q.value) / (hi * batch))
        };
        let exit = self.execution_price(q.stop, -d);
        let spent = d * (q.value - qty * exit)
            + self.fee * (q.value + qty * exit)
            + q.funding.max(0.)
            + q.value * r.add_buffer;
        let worst = if d > 0. {
            market.max(q.quote) * (1. + r.price_pad)
        } else {
            market.min(q.quote) * (1. - r.price_pad)
        };
        let unit_risk = d * (worst - exit) + self.fee * (worst + exit) + hi * r.add_buffer;
        let (budget, risk) = self.room.map_or((plan.budget, unit_risk), |s| {
            (
                plan.budget.min(s.budget) - s.risk,
                unit_risk.max(s.entry_risk),
            )
        });
        let risk_lots = lots((budget - spent) / (r.min_loss_per_unit.max(risk) * batch));
        let remaining = (plan.lots - q.held_lots).max(0);
        // If e.g. 1.5 lots are rounded to one, a remaining one lot can
        // still accommodate that last unit. Actual lots are clamped below.
        let unfilled = if plan.first_units.is_some() {
            (remaining as f64 / self.sizing.factor).ceil() as i64
        } else {
            self.sizing.units(remaining)
        };
        let mut n = unfilled.min(room).min(risk_lots);
        let c = &plan.choices;
        if deep {
            return self
                .sizing
                .lots(n.min(i64::from(c.deep_lots)))
                .min(remaining);
        }
        n = n.min(i64::from(c.add_lots));
        let mut limit = remaining;
        if let Some(mult) = c.add_multiple {
            let first = plan
                .first_units
                .unwrap_or_else(|| self.sizing.units(plan.first));
            n = n.min((first as f64 * mult).floor() as i64);
            if plan.first_units.is_some() {
                limit = limit.min((plan.first as f64 * mult).floor() as i64);
            }
        }
        // A scale trims an eligible order. A hard zero cap forbids it entirely.
        self.sizing
            .lots(n.min(((n as f64 * c.add_scale).floor() as i64).max(1)))
            .min(limit)
    }
}
