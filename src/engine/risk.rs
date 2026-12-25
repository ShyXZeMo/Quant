//! Holding decisions run on every mark, including while new exposure is blocked.
use super::{Account, Action, Order, Position, Reason, sizing::Inputs};
use crate::{
    domain::Side,
    strategy::{State, Var},
};

impl Inputs<'_> {
    fn holding(&self, side: Side, p: &Position, price: f64) -> State {
        let mut state = self.state;
        let s = side.sign();
        let exit = price * (1. - s * self.job.simulation.friction());
        let qty = p.lots as f64 * self.job.instrument.units();
        let net =
            ((exit - p.avg) * s - exit * self.job.simulation.fee()) * qty - p.fees - p.funding
                + p.banked;
        let quote = price * (1. - s * self.job.simulation.spread_bps / 20000.);
        state.set(Var::Side, s);
        state.set(Var::Entry, p.avg);
        state.set(Var::Gain, 100. * s * (quote - p.avg) / p.avg);
        state.set(Var::Age, (self.bar.visible() - p.opened_at) as f64 / 3600.);
        state.set(Var::Peak, p.peak);
        state.set(Var::Net, net);
        state.set(Var::Adds, p.adds as f64);
        state
    }

    fn exit(
        &self,
        p: &mut Position,
        side: Side,
        opposite: bool,
        can_reduce: bool,
    ) -> Option<(Reason, i64)> {
        let s = side.sign();
        let idx = side.index();
        let bar = self.bar;
        let r = &self.job.strategy.risk;
        let all = p.lots;
        let favorable = if self.market.flagged {
            bar.close
        } else if s > 0. {
            bar.high
        } else {
            bar.low
        };
        if let Some(net) = self.holding(side, p, favorable).get(Var::Net) {
            p.peak = p.peak.max(net);
        }
        let current = self.holding(side, p, bar.close);
        for (when, limit) in &self.plan.tighten {
            if when.eval(self.market, &current).is_some_and(|n| n != 0.)
                && let Some(d) = limit.eval(self.market, &current).filter(|n| n.abs() < 100.)
            {
                let goal = self
                    .job
                    .instrument
                    .round_price(p.avg * (1. - s * d / 100.), side == Side::Long);
                p.tighten(side, goal);
            }
        }
        if p.stop.is_some_and(|price| (bar.mark() - price) * s <= 0.) {
            return Some((Reason::Stop, all));
        }
        if p.protection.is_none() && p.target.is_some_and(|price| (bar.mark() - price) * s >= 0.) {
            return Some((Reason::Target, all));
        }
        let per_entry = self
            .job
            .strategy
            .execution
            .as_ref()
            .and_then(|e| e.lots.as_ref());
        if let Some(l) = per_entry {
            let hours = if p.adds > 0 {
                l.add_max_hours
            } else {
                l.max_hours
            };
            if (bar.visible() - p.opened_at) as f64 >= hours * 3600. {
                return Some((Reason::MaxAge, all));
            }
        }
        if r.max_holding_secs
            .is_some_and(|sec| bar.visible() - p.opened_at >= i64::from(sec))
        {
            return Some((Reason::MaxAge, all));
        }
        if opposite && r.exit_on_opposite {
            return Some((Reason::Opposite, all));
        }
        if self.market.valid_sample
            && (per_entry.is_none() || self.market.boundary)
            && self.plan.exits[idx].evaluate(self.market, &current) == Some(true)
        {
            return Some((Reason::Rule, all));
        }
        let notional = p.avg * p.lots as f64 * self.job.instrument.units();
        let reached = |pct: f64| p.peak >= notional * pct / 100.;
        if let Some(net) = current.get(Var::Net) {
            if r.breakeven_pct.is_some_and(reached) && net <= 0. {
                return Some((Reason::Stop, all));
            }
            if r.trailing_points_pct.is_some_and(|distance| {
                reached(distance) && p.peak - net >= notional * distance / 100.
            }) {
                return Some((Reason::Trail, all));
            }
        }
        if let Some(c) = &self.job.strategy.stages.adaptive {
            return super::adaptive::Mark {
                side,
                now: bar.ts,
                period: i64::from(self.job.strategy.period_secs),
                price: bar.close,
                trend: self.flow.map_or(0., |f| f.trend),
                fee: self.job.simulation.fee(),
                can_reduce,
            }
            .exit(p, c);
        }
        if let Some((arm, give)) = &self.plan.trailing {
            let held = current;
            if let (Some(arm), Some(give)) =
                (arm.eval(self.market, &held), give.eval(self.market, &held))
                && arm > 0.
                && give > 0.
                && give < 100.
            {
                if p.peak >= p.avg * p.lots as f64 * self.job.instrument.units() * arm / 100. {
                    p.armed = true;
                }
                if p.armed && held.get(Var::Net)? <= p.peak * (1. - give / 100.) {
                    return Some((Reason::Trail, all));
                }
                if p.armed
                    && can_reduce
                    && p.reduced == 0
                    && let Some(l) = per_entry
                {
                    let pct = if p.adds > 0 {
                        l.add_partial_pct
                    } else {
                        l.partial_pct
                    };
                    let lots = (all as f64 * pct / 100. + 1e-8).floor() as i64;
                    if lots > 0 {
                        return Some((Reason::Reduction, lots));
                    }
                }
            }
        }
        if can_reduce
            && let Some((condition, pct)) = self.plan.reductions.get(p.reduced)
            && condition
                .eval(self.market, &current)
                .is_some_and(|v| v != 0.)
        {
            p.reduced += 1;
            let lots = (all as f64 * pct / 100.).floor() as i64;
            if lots > 0 {
                return Some((Reason::Reduction, lots));
            }
        }
        None
    }

    pub fn protect(
        &self,
        account: &mut Account,
        opposite: Option<Side>,
        orders: &mut Vec<Order>,
        cancelled: &mut Vec<u64>,
    ) {
        for side in Side::BOTH {
            let leg = &mut account.legs[side.index()];
            if leg
                .order
                .as_ref()
                .is_some_and(|o| o.action == Action::Close)
            {
                continue;
            }
            let Some(p) = &mut leg.position else {
                continue;
            };
            let opposite = opposite == Some(side.other());
            let can_reduce = leg.order.is_none();
            let component = self
                .state
                .get([Var::ReduceLong, Var::ReduceShort][side.index()])
                .filter(|v| *v >= 1. || can_reduce)
                .map(|v| (p.lots as f64 * v + 1e-8).floor() as i64)
                .filter(|n| *n > 0);
            let result = if account.liquidating {
                Some((Reason::Maintenance, p.lots, None))
            } else if leg.parts.is_empty() {
                self.exit(p, side, opposite, can_reduce)
                    .map(|(r, n)| (r, n, None))
            } else {
                let mut first = None;
                for item in leg.parts.iter_mut().filter(|x| x.position.lots > 0) {
                    let action = self.exit(&mut item.position, side, opposite, can_reduce);
                    if let Some(price) = item.position.stop {
                        p.tighten(side, price)
                    }
                    if first.is_none()
                        && let Some((reason, n)) = action
                    {
                        first = Some((reason, n, Some(item.id)));
                        if reason == Reason::Reduction {
                            item.position.reduced += 1;
                        }
                    }
                }
                if p.stop
                    .is_some_and(|price| (self.bar.mark() - price) * side.sign() <= 0.)
                {
                    Some((Reason::Stop, p.lots, None))
                } else if leg
                    .order
                    .as_ref()
                    .is_some_and(|o| o.action == Action::Reduce)
                {
                    None
                } else {
                    first
                }
            };
            let result = result.or_else(|| {
                component.map(|n| {
                    (
                        if n == p.lots {
                            Reason::Recovery
                        } else {
                            Reason::Reduction
                        },
                        n,
                        None,
                    )
                })
            });
            if let Some((reason, lots, part)) = result {
                if let Some(pending) = leg.order.take() {
                    cancelled.push(pending.id);
                }
                let action = if lots == p.lots {
                    Action::Close
                } else {
                    Action::Reduce
                };
                let order = Order {
                    id: account.next_id,
                    signal_at: self.bar.ts,
                    visible_at: self.bar.visible(),
                    action,
                    side,
                    reason,
                    lots,
                    filled: 0,
                    budget_lots: 0,
                    stop_pct: None,
                    take_pct: None,
                    part,
                    intent: None,
                };
                account.next_id += 1;
                leg.order = Some(order.clone());
                orders.push(order);
            }
        }
    }
}
