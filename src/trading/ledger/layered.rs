//! Durable layered-machine image. Reuses the account lease, intent/receipt
//! tables and activity cursor. No model files or trading keys enter the view.
use super::{Bar, ExternalFill, Identity, Image, Ledger, Step, Store, View};
use crate::engine::{
    Receipt,
    layered::{
        Decisions,
        stream::{Paper, Portfolio},
    },
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(crate) struct Book {
    ledger: Ledger,
    key: Identity,
    scope: String,
    serial: i64,
}

impl Book {
    pub async fn open(store: &Store, key: Identity, scope: String) -> Result<Self> {
        ensure!(
            !store.root.join("TRADING_DISABLED").try_exists()?,
            "恢复目录禁用执行"
        );
        let ledger = Ledger::open(store, &key).await?;
        let serial = sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(ts),0) FROM decisions")
            .fetch_one(&ledger.db)
            .await?;
        Ok(Self {
            ledger,
            key,
            scope,
            serial,
        })
    }

    /// A price gap with inventory or a pending window is not reproducible
    /// from candles. Never resume exchange risk or silently reset paper cash.
    pub async fn restore(&self, f: &mut Portfolio) -> Result<()> {
        let old: Option<(String, String)> =
            sqlx::query_as("SELECT scope,state FROM machine WHERE singleton=1")
                .fetch_optional(&self.ledger.db)
                .await?;
        if let Some((scope, body)) = old {
            ensure!(
                self.key.environment == "paper" && scope == self.scope,
                "执行快照已变化，不能重复激活交易所任务"
            );
            #[derive(serde::Deserialize)]
            struct Snapshot {
                layered: Portfolio,
            }
            let mut prior = serde_json::from_str::<Snapshot>(&body)?.layered;
            prior.resume(f)?;
            *f = prior;
        }
        Ok(())
    }

    pub fn use_funding(&mut self, feed: crate::market::funding::Feed) -> Result<()> {
        self.ledger.funding.connect(&self.key, feed)
    }

    /// Run on the same single-writer clock as ordinary fills. No IO here.
    pub fn financing(
        &mut self,
        d: &Decisions<'_>,
        portfolio: &mut Portfolio,
        bar: Bar,
    ) -> Result<()> {
        self.ledger.funding.layered(portfolio, Some(d), bar.ts)?;
        self.ledger.funding.capture_layered(portfolio, bar);
        Ok(())
    }

    pub fn before_report(&mut self, portfolio: &Portfolio, lot: f64, fills: &[ExternalFill]) {
        self.ledger.funding.before_report(portfolio, lot, fills);
    }
    pub fn apply_funding(
        &mut self,
        d: &Decisions<'_>,
        portfolio: &mut Portfolio,
        through: i64,
    ) -> Result<bool> {
        self.ledger.funding.layered(portfolio, Some(d), through)?;
        Ok(self.ledger.funding.dirty())
    }
    pub async fn save(
        &mut self,
        d: &Decisions<'_>,
        portfolio: &Portfolio,
        broker: Option<&Paper>,
        mut latest: Value,
        steps: &[(Bar, Step, Vec<ExternalFill>)],
    ) -> Result<()> {
        let mut legs = [
            json!({"position":null,"order":null,"cooldown_until":0}),
            json!({"position":null,"order":null,"cooldown_until":0}),
        ];
        let mut allocations = vec![];
        for flow in portfolio.legs() {
            if let Some(a) = &flow.active {
                let leg = &mut legs[a.reference.side().index()];
                leg["order"] = json!(flow.pending.as_ref().map(|t| &t.order));
                if a.open() > 0 {
                    leg["position"] = json!({"opened_at":a.reference.stop_at as i64,"last_add":a.last_fill as i64,
                    "lots":a.open(),"budget":a.plan.lots,"pilot_price":a.pilot_price,"avg":flow.basis(d),
                    "stop":a.reference.stop,"target":a.limit.map(|l|l.level),"adds":a.stage,
                    "fees":flow.balance.fees,"funding":flow.balance.funds});
                }
            }
            let allocation= flow
            .active
            .as_ref()
            .map(|a| {
                let next = match a.stage {
                    0 if a.plan.choices.add_lots > 0 => Some(a.plan.choices.pullback),
                    1 if a.plan.choices.deep_lots > 0 => d.cfg.allocation.deep_pullback,
                    _ => None,
                };
                let pullback = next
                    .filter(|_| !a.releasing && a.bought > 0 && a.bought < a.plan.lots)
                    .map(|depth| a.pilot_price * (1. - a.dir() * depth));
                json!({"side":a.reference.side(),"stage":a.stage,"lots":a.open(),"budget":a.plan.budget,"planned":a.plan.lots,
                "pullback":pullback,"stop":a.reference.stop,"target":a.limit.map(|p|p.level),
                "released":a.sold,"wait_until":a.wait.map(|w|w.expires),"tags":a.plan.choices.tags})
            })
            .unwrap_or(Value::Null);
            if !allocation.is_null() {
                allocations.push(allocation);
            }
        }
        let flow = &portfolio.primary;
        let stats = portfolio.stats();
        latest["ts"] = json!(flow.last_close);
        latest["price"] = json!(flow.quote);
        latest["mark"] = json!(flow.mark);
        latest["allocation"] = allocations.first().cloned().unwrap_or(Value::Null);
        latest["allocations"] = json!(allocations);
        let (used, risk) = portfolio.exposure(d);
        latest["shared_budget"] =
            json!({"notional":used,"cap":d.cfg.context.cap,"reserved_risk":risk});
        let pending = portfolio.pending();
        latest["matching"] = json!({"pending":pending.first().map(|(_,t)|t.order.action),
            "orders":pending.iter().map(|(_,t)|&t.order).collect::<Vec<_>>(),"fills":stats.fills,"fallbacks":broker.map(|b|b.fallbacks)});
        let point = portfolio.point(d, flow.last_close as f64);
        let view = View {
            key: self.key.clone(),
            state: "已同步".into(),
            samples: flow.samples,
            last_ts: Some(flow.last_close),
            cash: point.cash,
            fills: stats.fills,
            pending: pending.len(),
            long_lots: point.long_lots,
            short_lots: point.short_lots,
        };
        let state = json!({"layered":portfolio,"broker":broker,"latest":latest,"account":{"legs":legs,"stats":stats}});
        let row = Image {
            scope: &self.scope,
            state: serde_json::to_string(&state)?,
            history: "",
            events: "",
            paused_at: None,
            pending: vec![],
        };
        let start = self.serial;
        self.ledger
            .save_image(row, &view, steps, false, |i, _, _| start + i as i64 + 1)
            .await?;
        self.serial += steps.len() as i64;
        Ok(())
    }
}

pub(crate) fn simulated_receipts(step: &Step) -> Vec<ExternalFill> {
    step.fills
        .iter()
        .map(|f| ExternalFill {
            id: format!("window-{}", f.order_id),
            receipt: Receipt {
                order_id: f.order_id,
                at: f.at,
                visible_at: f.visible_at,
                lots: f.lots,
                price: f.price,
                fee: f.fee,
            },
        })
        .collect()
}
