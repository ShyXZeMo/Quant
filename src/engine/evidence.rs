//! Explanations are derived from the evaluated tick. They are never fed
//! back into the signal or size calculation.
use super::{Account, Order, sizing::Inputs};
use crate::{
    domain::Side,
    strategy::{Clock, Frames, Var},
};
use serde_json::{Value, json};

impl Inputs<'_> {
    /// Only requested by the runner. Research does not allocate a report for
    /// every non-signal sample in a long backtest.
    pub(super) fn requirements(
        &self,
        account: &Account,
        ready: bool,
        at_ms: Option<i64>,
        raw: Option<Side>,
    ) -> Value {
        let mut report = json!({
            "ts":self.bar.ts,"at_ms":at_ms,"price":self.bar.close,"ready":ready,
            "valid":self.market.valid_sample,"warmed":self.market.warmed(self.plan),"flagged":self.market.flagged,
            "paused":account.paused,"liquidating":account.liquidating,"candidate":raw,
            "timing":self.job.strategy.timing,"period":self.job.strategy.period_secs,
            "confirm_samples":self.job.strategy.confirm_samples
        });
        for (name, side) in [("long", Side::Long), ("short", Side::Short)] {
            let mut state = self.state;
            state.set(Var::Side, side.sign());
            let entry = &self.plan.entries[side.index()];
            let leg = &account.legs[side.index()];
            report[name] = json!({"market":self.plan.market.evaluate(self.market,&state),
                "market_checks":self.plan.market.checks(self.market,&state),
                "direction":entry.evaluate(self.market,&self.state),
                "conditions":entry.checks(self.market,&self.state),
                "pending":leg.order.is_some(),"lots":account.lots(side),"cooldown":leg.cooldown_until});
        }
        report
    }
    pub(super) fn evidence(
        &self,
        account: &Account,
        side: Side,
        external: bool,
        orders: &[Order],
        rejected: Option<&str>,
    ) -> Value {
        let mut state = self.state;
        state.set(Var::Side, side.sign());
        let market = self.plan.market.evaluate(self.market, &state);
        let direction = &self.plan.entries[side.index()];
        let order = orders
            .iter()
            .find(|o| o.side == side && o.action.increase());
        let reason = if order.is_some() {
            "已生成委托"
        } else if let Some(reason) = rejected {
            reason
        } else if !external
            && self
                .job
                .strategy
                .events
                .as_ref()
                .is_some_and(|p| p.factors.is_some())
            && state.get(Var::EventScore).is_none()
        {
            "事件数据未覆盖或公布值不完整"
        } else if !external
            && self
                .job
                .strategy
                .events
                .as_ref()
                .and_then(|p| p.factors.as_ref())
                .is_some_and(|t| state.get(Var::EventRisk).is_some_and(|v| v >= t.halt))
        {
            "事件风险触及暂停阈值"
        } else if !external {
            "事件、模型或联动数据未就绪"
        } else if account.liquidating {
            "触发维持保证金保护"
        } else if account.paused {
            if account
                .performance
                .as_ref()
                .is_some_and(|m| m.report.halt_at.is_some())
            {
                "滚动净亏，跨日暂停开仓"
            } else {
                "当日保护已暂停开仓"
            }
        } else if self.market.flagged {
            "异常影线禁入"
        } else if market.is_none() {
            "市场过滤条件缺少输入"
        } else if market == Some(false) {
            "未通过市场过滤"
        } else {
            "行情或指标尚未就绪"
        };
        let mut values = json!({});
        for ind in &self.job.strategy.indicators {
            let Ok(slot) = self.plan.library.slot(&ind.id) else {
                continue;
            };
            let mut frames = json!({"cur":self.market.value(Clock::Current,slot),"prev":self.market.value(Clock::Previous,slot),"bar":self.market.value(Clock::Clean,slot)});
            for (idx, &p) in self.plan.periods.iter().enumerate() {
                let clock = if p == 3600 {
                    "hour".to_owned()
                } else {
                    format!("m{}", p / 60)
                };
                frames[clock] = json!(self.market.value(Clock::Higher(idx), slot));
            }
            values[&ind.id] = frames;
        }
        json!({"price":self.bar.close,"mark":self.bar.mark(),"reason":reason,
            "events":self.job.strategy.events.as_ref().map(|p|json!({"score":state.get(Var::EventScore),"age":state.get(Var::EventAge),
             "count":state.get(Var::EventCount),"risk":state.get(Var::EventRisk),"confidence":state.get(Var::EventConfidence),
             "surprise":state.get(Var::EventSurprise),"minutes":p.factors.is_some()})),
            "scores":{"direction_score":state.get(Var::DirectionScore),"direction":state.get(Var::Direction),"trend":state.get(Var::Trend),"regime_score":state.get(Var::RegimeScore),"atr_pct":state.get(Var::AtrPct)},
            "equity":state.get(Var::Equity),"market":market,"market_checks":self.plan.market.checks(self.market,&state),
            "conditions":direction.checks(self.market,&state),"direction":direction.evaluate(self.market,&state),
            "order":order,"primary":self.primary,"grade":self.grade,"indicators":values})
    }
}
