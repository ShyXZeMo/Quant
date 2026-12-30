//! A 5-minute setup is independent from a raw strategy pulse. A pending
//! candidate may be consumed exactly once, on a closed one-minute bar.
use super::confirmation_frame::Frame;
use crate::{
    domain::{Bar, Side},
    market::Market,
    strategy::{Plan, Retest, State, Var},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Candidate {
    pub side: Side,
    pub primary: bool,
    pub grade: f64,
    at: i64,
    price: f64,
    atr: f64,
    low: f64,
    // A retest may complete after a new 5-minute close, or a restart.
    // Keep the values that passed the original setup with the pending item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<Value>,
    #[serde(skip)]
    confirmation: Option<Value>,
}
impl Candidate {
    pub(super) fn evidence(self) -> Value {
        json!({"at": self.at, "price": self.price, "atr": self.atr,
            "setup": self.setup, "confirmation": self.confirmation})
    }

    fn confirm(&mut self, bars: &Frame, r: &Retest) -> bool {
        let n = bars.bars.len();
        let k = r.confirmation_minutes as usize;
        if n < k || self.atr <= 0. {
            return false;
        }
        let s = self.side.sign();
        let lower = |b: &Bar| if s > 0. { b.low } else { -b.high };
        let upper = |b: &Bar| if s > 0. { b.high } else { -b.low };
        let curr = &bars.bars[n - 1];
        let level = upper(&bars.bars[n - 2]);
        let (kind, depth, rebound, min_depth, min_rebound) = if self.at == curr.ts {
            let window = bars.bars.iter().rev().take(k);
            let low = window.clone().map(lower).fold(f64::INFINITY, f64::min);
            let high = window.map(upper).fold(f64::NEG_INFINITY, f64::max);
            (
                "breakout",
                high - low,
                s * curr.close - low,
                r.breakout_atr,
                r.rebound_atr,
            )
        } else {
            self.low = self.low.min(lower(curr) - s * self.price);
            (
                "retest",
                -self.low,
                s * (curr.close - self.price) - self.low,
                r.retest_atr,
                r.recovery_atr,
            )
        };
        let passed = s * curr.close > level
            && depth >= min_depth * self.atr
            && rebound >= min_rebound * self.atr;
        if passed {
            self.confirmation = Some(json!({
                "kind":kind, "at":curr.ts, "level":s*level, "close":curr.close,
                "depth_atr":depth/self.atr, "rebound_atr":rebound/self.atr,
                "min_depth_atr":min_depth, "min_rebound_atr":min_rebound
            }));
        }
        passed
    }
}

fn setup_inputs(state: &State, primary: bool, additional: bool) -> Value {
    let v = |name| state.get(name);
    json!({"primary":primary, "additional":additional,
        "firm":v(Var::Firm), "aligned":v(Var::Aligned), "adx":v(Var::Adx),
        "vol_ratio":v(Var::VolRatio), "pullback":v(Var::Pullback), "room":v(Var::Room),
        "votes":v(Var::Votes), "recent":v(Var::Recent), "burst":v(Var::Burst),
        "rsi_bias":v(Var::RsiBias), "atr_pct":v(Var::AtrPct), "side":v(Var::Side)})
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Qualification {
    minute: Frame,
    five: Frame,
    main: Frame,
    hour: Frame,
    four: Frame,
    pulse: Option<(Side, i64)>,
    last: [Option<i64>; 2],
    pending: Vec<Candidate>,
    blocked_until: i64,
}
impl Qualification {
    pub(super) fn discard_pending(&mut self) {
        self.pulse = None;
        self.pending.clear();
    }
    fn propose(&mut self, plan: &Plan, market: &Market, b: Bar) -> Result<Option<Candidate>> {
        let config = plan
            .strategy
            .execution
            .as_ref()
            .unwrap()
            .setup
            .as_ref()
            .unwrap();
        let Some((side, state)) = self.five.inputs(
            &self.main,
            &self.hour,
            &self.four,
            self.pulse,
            config.lookback,
        ) else {
            return Ok(None);
        };
        let [primary, additional, scale] = plan
            .setup
            .as_ref()
            .unwrap()
            .each_ref()
            .map(|f| f.eval(market, &state));
        let primary = primary.is_some_and(|v| v != 0.);
        let additional = additional.is_some_and(|v| v != 0.);
        if !primary && !additional {
            return Ok(None);
        }
        let grade = scale.unwrap_or_default();
        ensure!(grade > 0. && grade <= 1., "信号仓位系数应大于 0 且不超过 1");
        let i = usize::from(!primary);
        let bucket = (b.ts - 1) / i64::from(plan.strategy.period_secs);
        if plan.strategy.first && (self.last[0] == Some(bucket) || self.last[i] == Some(bucket)) {
            return Ok(None);
        }
        self.last[i] = Some(bucket);
        Ok(Some(Candidate {
            side,
            primary,
            grade,
            at: b.ts,
            price: b.close,
            atr: self.main.atr,
            low: 0.,
            setup: Some(setup_inputs(&state, primary, additional)),
            confirmation: None,
        }))
    }

    pub fn observe(&mut self, plan: &Plan, b: Bar, step: u32) {
        let opt = plan.strategy.execution.as_ref().unwrap();
        let period = i64::from(plan.strategy.period_secs);
        let native = i64::from(step);
        let ema = opt.setup.as_ref().map_or(20, |s| s.ema_period);
        self.main.update(b, native, period, ema, 101);
        if opt.confirmation.is_some() && native <= 60 {
            self.minute.update(b, native, 60, ema, 121);
        }
        if opt.setup.is_some() {
            self.five.update(b, native, 300, ema, 21);
            self.hour.update(b, native, 3600, ema, 2);
            self.four.update(b, native, 14400, ema, 2);
        }
    }
    pub fn update(
        &mut self,
        plan: &Plan,
        market: &Market,
        b: Bar,
        step: u32,
        raw: Option<Side>,
    ) -> Result<Option<Candidate>> {
        if !market.partial {
            self.observe(plan, b, step);
        }
        let opt = plan.strategy.execution.as_ref().unwrap();
        if market.wick_now
            && let Some(bars) = opt.wick_cooldown_bars
        {
            self.blocked_until =
                ((b.ts - i64::from(!market.partial)) / 300 + 1 + i64::from(bars)) * 300;
        }
        if !market.warmed(plan) || b.ts < self.blocked_until {
            self.pending.clear();
            return Ok(None);
        }
        let signal = if opt.setup.is_some() {
            let sig = if !market.partial && b.ts % 300 == 0 {
                self.propose(plan, market, b)?
            } else {
                None
            };
            if let Some(s) = raw {
                self.pulse = Some((s, b.ts / 300 * 300));
            }
            sig
        } else {
            raw.map(|side| Candidate {
                side,
                primary: true,
                grade: 1.,
                at: b.ts / 60 * 60,
                price: b.close,
                atr: self.main.atr,
                low: 0.,
                setup: None,
                confirmation: None,
            })
        };
        let mut ready = None;
        let new_primary = signal.as_ref().is_some_and(|s| s.primary);
        if let Some(sig) = signal {
            if !sig.primary || opt.confirmation.is_none() {
                ready = Some(sig);
            } else {
                self.pending.push(sig);
            }
        }
        if let Some(rule) = &opt.confirmation {
            let last = self.pending.len();
            let mut i = 0;
            self.pending.retain_mut(|item| {
                i += 1;
                if (market.partial || b.ts % 60 != 0) && !(new_primary && i == last) {
                    return true;
                }
                let age = b.ts / 60 * 60 - item.at;
                let expiry = i64::from(rule.retest_minutes) * 60;
                if age > expiry {
                    return false;
                }
                if item.confirm(&self.minute, rule) {
                    ready = Some(item.clone());
                    return false;
                }
                age < expiry
            });
        }
        Ok(ready)
    }
}
