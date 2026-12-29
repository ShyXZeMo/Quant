//! An individual probe isolates one source. Group checks use the saved
//! routes, but never mix in comparison snapshots or save test data as input.
use super::{Config, Kind, Plan, Provider, observe, public::Window, route};
use crate::{
    domain::Instrument,
    exchange::{public::Feed, venue::Venue},
    workbench::{
        contracts,
        interest::{STEP, venues},
        quotes,
        replay::check_range,
    },
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GroupTest {
    symbol: String,
    venues: Vec<Venue>,
    revision: i64,
}

// Compare an independent pre-close capture to the selected historical
// reading. This is diagnostic only, and never contributes a second time.
pub(super) async fn comparisons(
    plan: &Plan,
    symbol: &str,
    ts: i64,
    reference: Option<f64>,
) -> Vec<Value> {
    let Some(selected) = &plan.0 else {
        return vec![];
    };
    let used = plan.used(Kind::Interest);
    let used_sample = used.iter().any(|p| p.kind == Kind::Snapshot);
    let mut comparison = vec![];
    for p in selected
        .providers
        .iter()
        .filter(|p| p.kind == Kind::Snapshot && p.matches(symbol))
    {
        let mut row = json!({"name":p.name,"used":used.contains(&p)});
        if let Ok(samples) = observe::samples(&selected.db, p, symbol, ts, ts).await
            && let Some(point) = samples.first()
        {
            row["value"] = json!(point.value);
            row["age_ms"] = json!(ts * 1000 - point.observed_ms);
            if !used_sample && let Some(v) = reference.filter(|n| *n > 0.0) {
                row["difference_pct"] = json!((point.value / v - 1.) * 100.);
            }
        }
        comparison.push(row);
    }
    comparison
}

impl GroupTest {
    pub(crate) async fn run(self, db: &crate::storage::Store) -> Result<Value> {
        use crate::workbench::interest;
        use futures_util::{StreamExt, stream};
        let group: crate::exchange::venue::MarketGroup = self.venues.iter().copied().collect();
        ensure!(
            crate::exchange::venue::symbol_ok(&self.symbol)
                && !group.is_empty()
                && group.len() == self.venues.len(),
            "请选择有效合约及 1 至 4 家不同交易所"
        );
        let _permit = PROBES.try_acquire().context("测试请求过多，请稍后再试")?;
        let (revision, cfg) = Config::load(db).await?;
        ensure!(revision == self.revision, "行情接口已更新，请刷新后再试");
        let symbol = &self.symbol;
        let now = Utc::now().timestamp();
        let end = (now - 90).div_euclid(STEP) * STEP;
        let mut legs = stream::iter(group)
            .map(|venue| {
                let plan = Plan::select(db, cfg.clone(), false, |p| {
                    p.venue == venue && p.matches(symbol)
                });
                async move {
                    let plan = plan?;
                    let result = tokio::time::timeout(
                        Duration::from_secs(25),
                        plan.scope(Box::pin(interest::leg(
                            venue, symbol, end, end, now, None, None,
                        ))),
                    )
                    .await
                    .context("持仓量读取超时")
                    .and_then(|v| v);
                    Ok::<_, anyhow::Error>((venue, plan, result))
                }
            })
            .buffered(4);
        let mut sources = vec![];
        let mut sum = None;
        let mut valid = true;
        while let Some(part) = legs.next().await {
            let (venue, plan, result) = part?;
            let reference = result
                .as_ref()
                .ok()
                .and_then(|v| v.first())
                .filter(|v| v.ts == end)
                .map(|v| v.value);
            let checks = comparisons(&plan, symbol, end, reference).await;
            match result {
                Ok(rows) if rows.len() == 1 && rows[0].ts == end => {
                    let source = plan.used_interest().unwrap_or_else(|| "原生".to_owned());
                    sources.push(json!({"venue":venue,"source":source,"value":rows[0].value,"samples":checks}));
                    if let Some(ref mut total) = sum {
                        interest::combine(total, &rows)?
                    } else {
                        sum = Some(rows)
                    }
                }
                result => {
                    valid = false;
                    let detail = result
                        .err()
                        .map(|e| {
                            if let Some(code) = e
                                .downcast_ref::<reqwest::Error>()
                                .and_then(reqwest::Error::status)
                            {
                                return format!("原生 HTTP {}，没有可用备用数据", code.as_u16());
                            }
                            e.chain()
                                .map(|c| c.to_string())
                                .find(|s| s.contains("自定义来源均不可用"))
                                .unwrap_or_else(|| "持仓量读取失败，请单独测试该交易所".to_owned())
                        })
                        .unwrap_or_else(|| "该时点尚未发布".to_owned());
                    sources.push(json!({"venue":venue,"error":detail,"samples":checks}));
                }
            }
        }
        let total = if valid {
            sum.and_then(|s| s.first().map(|r| r.value))
        } else {
            None
        };
        Ok(json!({"ts":end,"symbol":symbol,"sources":sources,"total":total}))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Test {
    venue: Venue,
    kind: Kind,
    symbol: String,
    provider: Option<Provider>,
}

impl Test {
    pub(crate) async fn run(self) -> Result<Value> {
        let contract = self.venue.contract(&self.symbol)?;
        if let Some(p) = &self.provider {
            p.validate()?;
            ensure!(
                p.venue == self.venue && p.kind == self.kind && p.matches(&self.symbol),
                "测试合约、交易所或类型与接口不符"
            );
        } else {
            ensure!(!self.kind.collected(), "请选择采集接口");
        }
        let _permit = PROBES.try_acquire().context("测试请求过多，请稍后再试")?;
        let now = Utc::now().timestamp();
        let start = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(18),
            Box::pin(self.request(&contract, now)),
        )
        .await
        .context("测试超时")?;
        let mut reply = match result {
            Ok(value) => value,
            Err(error) => {
                if let Some(code) = error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                {
                    anyhow::bail!("原生接口返回 HTTP {}", code.as_u16())
                }
                if self.provider.is_none() && error.is::<reqwest::Error>() {
                    anyhow::bail!("原生接口连接失败")
                }
                return Err(anyhow::anyhow!("{}", error));
            }
        };
        reply["latency_ms"] = json!(start.elapsed().as_millis());
        reply["checked"] = json!(Utc::now().timestamp());
        reply["symbol"] = json!(self.symbol);
        reply["venue"] = json!(self.venue);
        Ok(reply)
    }
    async fn request(&self, contract: &str, now: i64) -> Result<Value> {
        let symbol = &self.symbol;
        let venue = self.venue;
        let provider = self.provider.as_ref();
        let end = (now - 90).div_euclid(STEP) * STEP;
        let mut inst = Instrument {
            symbol: symbol.clone(),
            exchange: venue.id().into(),
            tick_size: 1.,
            contract_size: 1.,
            lot_size: 1.,
        };
        Ok(match self.kind {
            Kind::Contracts => {
                let meta = if let Some(p) = provider {
                    contracts::decode(venue, symbol, &route::read_contract(p, symbol).await?)?
                } else {
                    contracts::instrument(venue, symbol).await?
                };
                json!({"tick_size":meta.tick_size,"contract_size":meta.contract_size,"lot_size":meta.lot_size})
            }
            Kind::Candles => {
                let start = end - 2 * STEP;
                if venue == Venue::Gate && provider.is_none_or(|p| p.columns.is_none()) {
                    inst = contracts::instrument(venue, symbol).await?;
                }
                let bars = if let Some(p) = provider {
                    let w = Window {
                        symbol,
                        period: "5m",
                        step: 300,
                        start,
                        end,
                        limit: 2,
                    };
                    route::read_bars(p, &Feed::new(&inst, 300)?, &w).await?
                } else {
                    quotes::recent(&inst, 300, start, end).await?
                };
                check_range(&bars, 300, start, end)?;
                json!({"ts":end,"close":bars[1].close,"points":bars.len(),"closed":true})
            }
            Kind::Interest => {
                let lo = end - STEP;
                let rows = if let Some(p) = provider {
                    route::read_interest(p, symbol, lo, end).await?
                } else {
                    match venue {
                        Venue::Binance => venues::binance_rest(contract, lo, end).await?,
                        Venue::Bitget => venues::bitget(symbol, lo, end).await?,
                        Venue::Okx => venues::okx(symbol, lo, end).await?,
                        Venue::Gate => venues::gate(symbol, None, lo, end, now).await?,
                    }
                };
                ensure!(
                    rows.len() == 2 && rows[0].ts == lo && rows[1].ts == end,
                    "未返回连续两笔持仓量"
                );
                crate::market::OpenInterest::validate(&rows)?;
                json!({"ts":end,"value":rows[1].value,"points":rows.len()})
            }
            Kind::Snapshot => {
                let p = provider.context("请选择快照来源")?;
                let value = route::read_snapshot(p, symbol).await?;
                let now = Utc::now().timestamp_millis();
                let (at, quantity) = p
                    .columns
                    .as_ref()
                    .context("缺少观测映射")?
                    .snapshot(p, symbol, &value, now)?;
                json!({"ts":at/1000,"value":quantity,"age_s":(now-at)/1000,"sampled":true})
            }
            Kind::Stream => {
                let (bar, closed, at) =
                    observe::probe(provider.context("请选择订阅来源")?, symbol).await?;
                json!({"ts":at/1000,"close":bar.close,"closed":closed})
            }
        })
    }
}
