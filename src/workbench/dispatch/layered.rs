use super::{ExternalFill, Guards, Protection, Runner, route::Layered};
use crate::{
    domain::Instrument,
    engine::{
        Reason,
        layered::{Decisions, stream::Portfolio},
    },
};
use anyhow::{Context, Result, ensure};

impl Runner<'_> {
    /// Verify position and native protection at the close and before every
    /// order. Private reads do not occur for each passive trade print.
    pub(in crate::workbench) async fn submit_layered(
        &self,
        contract: &Instrument,
        d: &Decisions<'_>,
        portfolio: &Portfolio,
        index: usize,
        guards: &mut Guards,
        recovery: &mut super::Recovery,
    ) -> Result<Vec<ExternalFill>> {
        let cfg = d.cfg;
        let flow = portfolio.leg(index);
        let t = flow.pending.as_ref().context("缺少实时委托")?;
        let o = &t.order;
        ensure!(
            o.reason != Reason::Maintenance,
            "触发维持保证金限制，请对账"
        );
        ensure!(
            (o.reason == Reason::NetTarget) == t.limit.is_some(),
            "保护限价与意图不匹配"
        );
        let route = Layered {
            instrument: contract,
            cfg,
            flow,
            positions: portfolio.positions(),
        };
        let visible = (t.visible * 1000.).round() as i64;
        let mut observed = visible;
        if o.action.increase() {
            observed = observed.min((t.requested * 1000.).round() as i64);
            if let Some(a) = &flow.active
                && a.bought == 0
            {
                observed = observed.min((a.reference.entry.at * 1000.).round() as i64);
            }
        }
        let check = Protection {
            runner: self,
            guards,
            instrument: contract,
            mode: crate::exchange::private::PositionMode::required(cfg.hedge),
            expected: portfolio.positions(),
        };
        recovery.audit(Some(&check), visible, true).await?;
        let mut fills = vec![];
        if o.action.increase() {
            if recovery.blocked(observed, super::recovery::ENTRY_MS) {
                return Err(super::recovery::Expired.into());
            }
            let a = flow.active.as_ref().context("入场计划不存在")?;

            let reserved = portfolio.exposure(d).0;
            let worst =
                contract.round_price(flow.quote * (1. + cfg.costs.simulation.friction()), true);
            ensure!(
                d.sizing
                    .allows(a.value + worst * o.remaining() as f64 * contract.units())
                    && (!cfg.hedge
                        || d.sizing.allows(
                            reserved
                                + (worst - t.reserve.context("增加风险前缺少预留额度")?).max(0.)
                                    * o.remaining() as f64
                                    * contract.units()
                        )),
                "实时价格已超过策略名义上限"
            );
            ensure!(
                a.dir() * (flow.mark - a.reference.stop) > 0.,
                "标记价已触及参照止损"
            );
        }
        self.submit(
            &route,
            o,
            flow.quote,
            guards,
            &mut fills,
            observed + super::recovery::ENTRY_MS,
        )
        .await?;
        Ok(fills)
    }
}

#[cfg(test)]
mod tests;
