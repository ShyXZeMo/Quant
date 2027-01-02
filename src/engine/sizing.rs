//! Sizing allocates an integer lot budget. It cannot modify stop or execution rules.
use super::{Account, KellyEstimate};
use crate::{
    config::Job,
    domain::{Bar, Side},
    market::Market,
    strategy::{Plan, Sizing, State, Var},
};

#[derive(serde::Serialize)]
pub struct Budget {
    pub lots: i64,
    pub target: i64,
    pub stop: Option<f64>,
    pub take: Option<f64>,
}

fn kelly(win: f64, odds: f64, fraction: f64) -> f64 {
    if odds <= 0. {
        return 0.;
    }
    ((win - (1. - win) / odds) * fraction).clamp(0., 1.)
}

pub(super) struct Inputs<'a> {
    pub job: &'a Job,
    pub plan: &'a Plan,
    pub market: &'a Market,
    pub bar: Bar,
    pub state: State,
    pub flow: Option<super::adaptive::Decision>,
    pub primary: bool,
    pub grade: f64,
}

impl Inputs<'_> {
    pub(super) fn estimate(&self) -> Option<KellyEstimate> {
        let (min, fraction) = match self.job.strategy.sizing {
            Sizing::Historical {
                min_trades,
                fraction,
            }
            | Sizing::Settled {
                min_trades,
                fraction,
            } => (min_trades, fraction),
            _ => return None,
        };
        let sample = self.job.basis.as_ref()?.before(self.bar.visible());
        Some(KellyEstimate {
            closed: sample.map_or(0, |s| s.count()),
            share: sample
                .and_then(|s| s.rates(min))
                .map(|(win, odds)| kelly(win, odds, fraction)),
        })
    }

    pub fn budget(&self, account: &Account, side: Side) -> Option<Budget> {
        let Self {
            job,
            plan,
            market,
            bar,
            ..
        } = *self;
        let i = side.index();
        let pos = account.legs[i].position.as_ref();
        let equity = account.equity(bar.mark(), job.instrument.units());
        let (available, room) = account.capacity(job, side, bar.mark(), true);
        let leverage = job.strategy.leverage as f64;
        let price = job.instrument.round_price(
            bar.close * (1. + side.sign() * job.simulation.friction()),
            side == Side::Long,
        );
        if price <= 0. || available <= 0. {
            return None;
        }
        let fee = job.simulation.fee();
        let capacity = (available / (1. / leverage + fee + job.simulation.friction())).min(room);
        let mut state = self.state;
        state.set(Var::Entry, price);
        state.set(Var::Side, side.sign());
        state.set(Var::Capacity, capacity / price);
        state.set(Var::Principal, job.simulation.capital);
        state.set(Var::Leverage, leverage);
        state.set(Var::LotSize, job.instrument.units());
        state.set(Var::Adds, pos.map_or(0., |p| p.adds as f64));
        let percentage = |formula: &Option<crate::strategy::Formula>| -> Option<Option<f64>> {
            if let Some(f) = formula {
                let d = f.eval(market, &state)?;
                if !(0. < d && d < 100.) {
                    return None;
                }
                Some(Some(d))
            } else {
                Some(None)
            }
        };
        let (stop, take) = if let Some(cfg) = &job.strategy.stages.adaptive {
            if (bar.mark() / bar.close - 1.).abs() >= 0.01 {
                return None;
            }
            let atr = pos
                .and_then(|p| p.protection.as_ref())
                .map(|a| a.atr)
                .or_else(|| self.flow.map(|v| v.atr))?;
            let (stop, take) = cfg.distances(atr, bar.close)?;
            if pos.is_none()
                && side.sign() * (bar.mark() - bar.close * (1. - side.sign() * stop / 100.)) <= 0.
            {
                return None;
            }
            (Some(stop), Some(take))
        } else {
            (percentage(&plan.stop[i])?, percentage(&plan.take[i])?)
        };
        let reserve_price = if self.flow.is_some() {
            bar.mark().max(bar.close) * 1.0025
        } else {
            price
        };
        let lots = |target: f64| job.instrument.lots_for(target, reserve_price.max(price));
        let max_lots = lots(capacity).min(1_000_000_000_000);
        let cfg = &job.strategy.stages;
        if let Some(p) = pos.filter(|_| cfg.pilot_pct < 100.) {
            let left = p.budget - p.lots;
            let count = i64::from(cfg.max_adds - p.adds).max(1);
            let mut chunk = ((left + count - 1) / count).min(max_lots);
            if let Some(budget) = cfg.reserve_risk_usdt {
                // Keep the original stop and reserve the cost of closing the
                // pilot. The pullback cannot consume more than the plan.
                let protection = p.stop?;
                let unit = job.instrument.units();
                let above = bar.mark().max(price) * 1.0025;
                let distance = side.sign() * (price - protection);
                let mark_distance = side.sign() * (bar.mark() - protection);
                let margin = (0.003 * p.pilot_price.unwrap_or(p.avg))
                    .max(p.protection.as_ref().map_or(0., |a| 0.5 * a.atr));
                if distance.min(mark_distance) < margin
                    || (bar.mark() / bar.close - 1.).abs() >= 0.01
                {
                    return None;
                }
                let open_risk = ((p.avg - protection) * side.sign()).max(0.) + 0.0065 * p.avg;
                let spent = open_risk * p.lots as f64 * unit + p.funding.max(0.);
                let mut left = budget - spent;
                // A linked shared plan also reserves the peer's stop loss
                // and every increase still awaiting a fill. Fixed splits
                // retain their original independent per-leg budget.
                if job.strategy.hedge && job.strategy.risk.long_share_pct.is_none() {
                    let peer = &account.legs[side.other().index()];
                    let sign = side.other().sign();
                    if let Some(p) = &peer.position {
                        let per_unit = ((p.avg - p.stop?) * sign).max(0.) + 0.0065 * p.avg;
                        left -= per_unit * p.lots as f64 * unit + p.funding.max(0.);
                    }
                    if let Some(o) = peer.order.as_ref().filter(|o| o.action.increase()) {
                        let stop =
                            peer.position.as_ref().and_then(|p| p.stop).or_else(|| {
                                o.stop_pct.map(|pct| price * (1. - sign * pct / 100.))
                            })?;
                        let per_unit = ((price - stop) * sign).max(0.) + 0.009 * above;
                        left -= per_unit * o.remaining() as f64 * unit;
                    }
                }
                let max_loss = (left / ((distance + 0.009 * above) * unit)).floor() as i64;
                let remaining = (p.budget - p.lots) as f64 * p.avg;
                chunk = chunk.min(max_loss).min((remaining / above).floor() as i64);
            }
            return (chunk > 0).then_some(Budget {
                lots: chunk,
                target: p.budget,
                stop,
                take,
            });
        }
        let loss = |share: f64, d: f64| equity * share / (d / 100. + 2. * fee);
        let mut precise = None;
        let target = match &job.strategy.sizing {
            Sizing::Fixed { notional_usdt } => {
                if *notional_usdt > capacity {
                    0
                } else {
                    lots(*notional_usdt)
                }
            }
            Sizing::Lots { lots } => {
                if *lots > max_lots {
                    0
                } else {
                    *lots
                }
            }
            Sizing::Ratio { pct } => lots(capacity * pct / 100.),
            Sizing::Margin { pct } => lots(available * leverage * pct / 100.),
            Sizing::Principal { .. }
            | Sizing::Equity { .. }
            | Sizing::LotFormula { .. }
            | Sizing::NotionalFormula { .. } => {
                let value = plan.size.as_ref()?.eval(market, &state)?;
                if !value.is_finite() || value <= 0. || value > 1e12 {
                    return None;
                }
                let unit_price = reserve_price.max(price) * job.instrument.units();
                let quantity = match job.strategy.sizing {
                    Sizing::LotFormula { .. } => value,
                    Sizing::NotionalFormula { .. } => value / unit_price,
                    Sizing::Principal { .. } if value <= 100. => {
                        job.simulation.capital * leverage * value / 100. / unit_price
                    }
                    Sizing::Equity { .. } if value <= 100. => {
                        equity * leverage * value / 100. / unit_price
                    }
                    _ => return None,
                };
                // No silent increase to the minimum lot. A strategy cannot
                // enlarge the account's margin room or the per-leg risk cap.
                if !quantity.is_finite() || quantity <= 0. {
                    return None;
                }
                let limited = quantity.min(max_lots as f64);
                precise = Some(limited);
                limited.floor() as i64
            }
            Sizing::Expression { .. } => {
                let pct = plan.size.as_ref()?.eval(market, &state)?;
                if !(pct > 0. && pct <= 100.) {
                    return None;
                }
                precise = Some(capacity * pct / 100. / price / job.instrument.units());
                lots(capacity * pct / 100.)
            }
            Sizing::Loss { max_loss_pct } => lots(loss(max_loss_pct / 100., stop?)),
            Sizing::Kelly {
                fraction,
                win_rate_pct,
                reward_risk,
            } => lots(available * leverage * kelly(win_rate_pct / 100., *reward_risk, *fraction)),
            Sizing::Historical { .. } => lots(available * leverage * self.estimate()?.share?),
            Sizing::Settled { .. } => lots(loss(self.estimate()?.share?, stop?)),
        }
        .min(max_lots);
        let target = if job
            .strategy
            .execution
            .as_ref()
            .is_some_and(|e| e.lots.is_some())
        {
            self.cap_by_risk(account, side, price, stop, precise.unwrap_or(target as f64))?
                .min(max_lots)
        } else if self.grade != 1. {
            (target as f64 * self.grade).floor() as i64
        } else {
            target
        };
        let mut pilot = (target as f64 * cfg.pilot_pct / 100. + 1e-10).floor() as i64;
        if cfg.reserve_risk_usdt.is_some() && target > 0 {
            pilot = pilot.max(1);
        }
        (pilot > 0).then_some(Budget {
            lots: pilot,
            target,
            stop,
            take,
        })
    }
}

/// An empty account at the last visible sample, before signal qualification.
/// Uses the same sizing plan and price rounding as a real candidate. Never
/// inserts an order or changes the state of a running account.
pub(crate) fn preview(job: &Job, plan: &Plan) -> anyhow::Result<serde_json::Value> {
    use serde_json::json;
    let mut engine = super::Engine::new(job, plan);
    let mut state = State::default();
    let mut ready = false;
    let mut flow = None;
    for &bar in &job.data.bars {
        if let Some(clock) = engine.adaptive.as_mut() {
            flow = Some(clock.decide(job, bar, None, [true; 2], false)?);
        }
        (state, ready) = engine.observe(job, plan, job.data.signal(bar)?, job.simulation.capital);
    }
    let bar = *job
        .data
        .bars
        .last()
        .ok_or_else(|| anyhow::anyhow!("缺少收盘行情"))?;
    let inputs = Inputs {
        job,
        plan,
        market: &engine.market,
        flow,
        bar,
        state,
        primary: true,
        grade: 1.,
    };
    let side = |side: Side| {
        let mut preview = Inputs { ..inputs };
        if let Some((view, cfg)) = flow.zip(job.strategy.stages.adaptive.as_ref()) {
            preview.grade = if view.allocate(cfg, side, bar.close, None).reduced {
                0.2
            } else {
                1.
            };
        }
        let budget = preview.budget(&engine.account, side)?;
        let price = job.instrument.round_price(
            bar.close * (1. + side.sign() * job.simulation.friction()),
            side == Side::Long,
        );
        let qty = job.instrument.units() * budget.lots as f64;
        Some(
            json!({"lots":budget.lots,"target_lots":budget.target,"units":qty,"entry":price,
           "notional":price*qty,"stop_pct":budget.stop,"take_pct":budget.take}),
        )
    };
    Ok(
        json!({"ts":bar.ts,"symbol":job.instrument.symbol,"price":bar.close,"instrument":job.instrument,
        "capital":job.simulation.capital,"fee":job.simulation.fee(),"leverage":job.strategy.leverage,
        "long":side(Side::Long),"short":side(Side::Short),"ready":ready&&engine.market.ready(plan),
        "atr_pct":state.get(Var::AtrPct),"lot_notional":job.instrument.units()*bar.close,
        "direction":state.get(Var::Direction),"direction_score":state.get(Var::DirectionScore),
        "regime_score":state.get(Var::RegimeScore),"trend":state.get(Var::Trend),
        "needs_basis":matches!(job.strategy.sizing,Sizing::Historical{..}|Sizing::Settled{..})}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_formulas_respect_units_rounding_and_cash() -> anyhow::Result<()> {
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        job.strategy.leverage = 2;
        for (method, expression, expected) in [
            ("principal", "25", 5),
            ("equity", "25", 5),
            ("lot_formula", "PRINCIPAL / 100 + 0.9", 10),
            ("lot_formula", "LOT_SIZE + LEVERAGE", 3),
            ("notional_formula", "PRINCIPAL * 0.5", 5),
            ("lot_formula", "0.9", 0),
            ("lot_formula", "1e6", 19),
            ("principal", "IF(side > 0, 105, 2)", 0),
        ] {
            job.strategy.sizing =
                serde_json::from_value(json!({"method":method,"expression":expression}))?;
            let p = job.compile()?;
            let q = preview(&job, &p)?;
            assert_eq!(
                q["long"]["lots"].as_i64().unwrap_or(0),
                expected,
                "{method} {expression} {q}"
            );
        }
        job.strategy.sizing = Sizing::Principal {
            expression: "101".into(),
        };
        assert!(job.compile().is_err());
        job.strategy.sizing = Sizing::LotFormula {
            expression: "1000".into(),
        };
        job.strategy.risk.max_notional_usdt = Some(295.);
        assert_eq!(preview(&job, &job.compile()?)?["long"]["lots"], 2);
        Ok(())
    }
}
