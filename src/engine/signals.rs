use super::{Account, Action, Order, Reason, Signal, sizing::Inputs};
use crate::{
    domain::{Bar, Side},
    market::Market,
    strategy::{Plan, State, Var},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Confirmation {
    last: Option<Side>,
    streak: u32,
    triggered: [Option<i64>; 2],
}

impl Confirmation {
    pub(super) fn discard_pending(&mut self) {
        self.last = None;
        self.streak = 0;
        // Keep the once-per-period trigger history across reconnects.
    }
    pub fn decide(
        &mut self,
        plan: &Plan,
        market: &Market,
        bar: Bar,
        state: &State,
    ) -> Option<Side> {
        if !market.ready(plan) {
            if market.valid_sample {
                self.last = None;
                self.streak = 0;
            }
            return None;
        }
        let [long, short] = plan
            .entries
            .each_ref()
            .map(|g| g.evaluate(market, state) == Some(true));
        let signal = match (long, short) {
            (true, false) => Some(Side::Long),
            (false, true) => Some(Side::Short),
            _ => None,
        };
        let signal = signal.filter(|side| {
            if plan.strategy.stages.adaptive.is_none() {
                return true;
            }
            let mut direction = *state;
            direction.set(Var::Side, side.sign());
            plan.market.evaluate(market, &direction) == Some(true)
        });
        if self.last == signal {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.last = signal;
            self.streak = 1;
        }
        let side = signal?;
        let cfg = &plan.strategy;
        let bucket = (bar.ts - i64::from(!market.partial)) / i64::from(cfg.period_secs);
        let slot = if cfg.hedge { side.index() } else { 0 };
        if self.streak < cfg.confirm_samples || cfg.first && self.triggered[slot] == Some(bucket) {
            return None;
        }
        self.triggered[slot] = Some(bucket);
        Some(side)
    }
}

impl Inputs<'_> {
    fn permitted(&self, account: &Account, side: Side, external: bool) -> bool {
        let mut state = self.state;
        state.set(Var::Side, side.sign());
        external
            && !account.liquidating
            && !account.paused
            && (self.market.ready(self.plan)
                || self
                    .job
                    .strategy
                    .execution
                    .as_ref()
                    .is_some_and(|r| r.confirmation.is_some() || r.setup.is_some())
                    && self.market.warmed(self.plan))
            && self.plan.market.evaluate(self.market, &state) == Some(true)
    }

    fn increase(
        &self,
        account: &mut Account,
        side: Side,
        reason: Reason,
        orders: &mut Vec<Order>,
    ) -> Result<(), &'static str> {
        let leg = &account.legs[side.index()];
        if leg.order.is_some() {
            return Err("存在未完成委托");
        }
        if self.bar.visible() < leg.cooldown_until {
            return Err("平仓后冷却期");
        }
        if !self.job.strategy.hedge {
            let other = &account.legs[side.other().index()];
            if other.position.is_some() {
                return Err("单向模式已有反向仓位");
            }
            if other.order.is_some() {
                return Err("单向模式已有反向委托");
            }
        }
        let action = if let Some(p) = &leg.position {
            let stages = &self.job.strategy.stages;
            if let Some(a) = &p.protection {
                if reason != Reason::Pullback {
                    return Err("已有持仓，追加仅在回踩条件满足时执行");
                }
                if !a.reserve {
                    return Err("计划不允许继续追加");
                }
            }
            if stages.deep_pullback_pct.is_some() && (reason != Reason::Pullback || p.add_consumed)
            {
                return Err("须等待完整的上一次成交，且同一阶段仅尝试一次");
            }
            if p.adds >= stages.max_adds {
                return Err("已达到加仓次数上限");
            }
            if p.pilot_incomplete {
                return Err("试仓尚未全部成交");
            }
            if p.reduced > 0 {
                return Err("减仓后不再加仓");
            }
            if self.bar.visible() - p.last_add < i64::from(stages.add_delay_secs) {
                return Err("未到最短加仓间隔");
            }
            let anchor = p.pilot_price.unwrap_or(p.avg);
            let required = if p.adds == 1 {
                stages.deep_pullback_pct.or(stages.pullback_pct)
            } else {
                stages.pullback_pct
            };
            if let Some(d) = required
                && (anchor - self.bar.close) * side.sign() < anchor * d / 100.
            {
                return Err("未达到加仓回调幅度");
            }
            Action::Add
        } else {
            if self.flow.is_some_and(|v| v.intent.is_none()) {
                return Err("尚未确认分仓信号");
            }
            if !self.primary {
                return Err("仅允许已有持仓加仓");
            }
            Action::Open
        };
        // A confirmed pullback consumes the current attempt even if the
        // remaining budget cannot buy one lot. Only a full receipt unlocks more.
        if action == Action::Add
            && let Some(p) = &mut account.legs[side.index()].position
        {
            if self.job.strategy.stages.deep_pullback_pct.is_some() {
                p.add_consumed = true;
            } else if let Some(a) = &mut p.protection {
                a.reserve = false;
            }
        }
        let Some(budget) = self.budget(account, side) else {
            return Err(match self.estimate().map(|s| s.share) {
                Some(None) => "已可见的回测样本不足",
                Some(Some(x)) if x <= 0. => "回测样本的凯利比例不为正",
                _ => "可用保证金、合约步长或分仓预算不满足",
            });
        };
        let order = Order {
            id: account.next_id,
            signal_at: self.bar.ts,
            visible_at: self.bar.visible(),
            action,
            side,
            reason,
            lots: budget.lots,
            filled: 0,
            budget_lots: budget.target,
            stop_pct: budget.stop,
            take_pct: budget.take,
            part: None,
            intent: if action == Action::Open {
                self.flow.and_then(|v| v.intent)
            } else {
                None
            },
        };
        account.next_id += 1;
        account.legs[side.index()].order = Some(order.clone());
        orders.push(order);
        Ok(())
    }

    pub fn decide(
        &self,
        account: &mut Account,
        raw: Option<Side>,
        external: bool,
    ) -> (Vec<Order>, Vec<u64>, Option<Signal>) {
        let mut orders = vec![];
        let mut cancelled = vec![];
        // Entry permissions can change while an order is partially filled.
        // A non-sampling tick still enforces clock, event and account guards.
        for side in Side::BOTH {
            let leg = &account.legs[side.index()];
            if leg
                .order
                .as_ref()
                .is_some_and(|order| order.action.increase())
                && (!external
                    || self.market.flagged
                    || account.paused
                    || account.liquidating
                    || self.market.valid_sample && !self.permitted(account, side, external)
                    || self.job.strategy.risk.exit_on_opposite && raw == Some(side.other()))
                && let Some(order) = account.legs[side.index()].order.take()
            {
                cancelled.push(order.id);
            }
        }
        self.protect(account, raw, &mut orders, &mut cancelled);
        let mut signal = raw.map(|side| Signal {
            ts: self.bar.ts,
            visible_at: self.bar.visible(),
            side,
            allowed: self.flow.is_none_or(|v| v.waiting.is_none())
                && self.permitted(account, side, external),
            estimate: self.estimate(),
            evidence: None,
        });
        let rejected = signal.as_ref().filter(|s| s.allowed).and_then(|s| {
            self.increase(account, s.side, Reason::Signal, &mut orders)
                .err()
        });
        if self.job.strategy.stages.pullback_pct.is_some() {
            for side in Side::BOTH {
                if account.lots(side) > 0 && self.permitted(account, side, external) {
                    let _ = self.increase(account, side, Reason::Pullback, &mut orders);
                }
            }
        }
        if self.job.data.trade_from.is_some()
            && let Some(s) = &mut signal
        {
            let mut evidence = self.evidence(
                account,
                s.side,
                external,
                &orders,
                self.flow.and_then(|v| v.waiting).or(rejected),
            );
            if let Some(view) = self.flow {
                evidence["staged"] = serde_json::json!(view);
            }
            s.evidence = Some(evidence);
        }
        (orders, cancelled, signal)
    }
}
