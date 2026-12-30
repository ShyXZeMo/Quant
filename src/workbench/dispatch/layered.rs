use super::{ExternalFill, Guards, Route, Runner, route::Layered, verify_inventory};
use crate::{
    domain::Instrument,
    engine::{
        Reason,
        layered::{Decisions, stream::Portfolio},
    },
    strategy::layers::Policy,
};
use anyhow::{Context, Result, ensure};

impl Runner<'_> {
    /// Verify position and native protection at the close and before every
    /// order. Private reads do not occur for each passive trade print.
    pub(in crate::workbench) async fn check_layered(
        &self,
        contract: &Instrument,
        cfg: &Policy,
        portfolio: &Portfolio,
        guards: &Guards,
    ) -> Result<()> {
        let route = Layered {
            instrument: contract,
            cfg,
            flow: &portfolio.primary,
            positions: portfolio.positions(),
        };
        let snapshot = self.snapshot().await?;
        verify_inventory(&route, &[], &snapshot)?;
        guards.check_exposure(route.exposure_after(&[])?)?;
        if guards.0.iter().any(Option::is_some) {
            guards
                .verify(
                    &self.api,
                    contract,
                    route.terms().mode,
                    &self.peers().await?.symbols,
                )
                .await?;
        }
        Ok(())
    }
    pub(in crate::workbench) async fn submit_layered(
        &self,
        contract: &Instrument,
        d: &Decisions<'_>,
        portfolio: &Portfolio,
        index: usize,
        guards: &mut Guards,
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
        self.check_layered(contract, cfg, portfolio, guards).await?;
        let mut fills = vec![];
        if o.action.increase() {
            ensure!(
                chrono::Utc::now().timestamp_millis() - ((t.visible * 1000.).round() as i64) < 5000,
                "行情已过期，停止增加风险"
            );
            let a = flow.active.as_ref().context("入场计划不存在")?;

            let reserved = portfolio.exposure(d).0;
            let worst =
                contract.round_price(flow.quote * (1. + cfg.costs.simulation.friction()), true);
            ensure!(
                a.value + worst * o.remaining() as f64 * contract.units() <= cfg.context.cap + 1e-6
                    && (!cfg.hedge
                        || reserved
                            + (worst - t.reserve.context("增加风险前缺少预留额度")?).max(0.)
                                * o.remaining() as f64
                                * contract.units()
                            <= cfg.context.cap + 1e-6),
                "实时价格已超过策略名义上限"
            );
            ensure!(
                a.dir() * (flow.mark - a.reference.stop) > 0.,
                "标记价已触及参照止损"
            );
        }
        self.submit(&route, o, flow.quote, guards, &mut fills)
            .await?;
        Ok(fills)
    }
}

#[cfg(test)]
mod tests;
