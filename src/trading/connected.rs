//! Journal a new exchange-backed session. Unlike a historical replay, the
//! account starts flat at the activation boundary. Pre-activation bars only
//! warm indicators and can never generate executable instructions.
use super::{ExternalFill, Trader, ledger::Persisted};
use crate::{
    config::Job,
    domain::{Bar, Side},
    engine::{Account, Engine, Order},
    market::{Publications, archive::TapeHash},
    strategy::Plan,
};
use anyhow::{Context, Result, ensure};

pub(crate) struct Session {
    trader: Trader,
    image: Persisted,
    digest: TapeHash,
    plan: Plan,
    job: Job,
}

impl Session {
    pub async fn arm(trader: Trader, job: Job) -> Result<Self> {
        ensure!(
            trader.key.environment == "recorded",
            "仅允许交易所回执进入此账本"
        );
        ensure!(
            trader.ledger.previous().await?.is_none(),
            "账户已有历史任务，请先对账并创建新任务"
        );
        ensure!(
            job.data.references.is_empty() && job.strategy.events.is_none(),
            "该信号依赖额外行情或事件，当前未接入交易所跟随"
        );
        let anchor = job.data.trade_from.context("交易所任务缺少启动边界")?;
        let plan = job.compile()?;
        let mut state = Engine::new(&job, &plan);
        let mut digest = TapeHash::default();
        for &b in &job.data.bars {
            ensure!(b.ts <= anchor, "预热不能进入交易区间");
            let step = state.advance(&job, &plan, b, &[])?;
            ensure!(
                step.orders.is_empty() && step.fills.is_empty(),
                "预热生成了交易请求"
            );
            digest.push(b);
        }
        ensure!(
            state.last.is_some_and(|b| b.ts == anchor),
            "预热缺少最新闭合行情"
        );
        state.explain = true;
        let image = Persisted {
            scope: trader.scope(&job)?,
            state,
            history: digest.hex(),
            events: Publications::default().through(&job, anchor)?,
            paused_at: None,
        };
        Ok(Self {
            trader,
            plan,
            job,
            image,
            digest,
        })
    }

    pub fn last(&self) -> i64 {
        self.image.state.last.expect("initialized").ts
    }
    pub(crate) fn set_cross(&mut self, rows: Vec<crate::market::CrossClose>) {
        self.job.data.cross = rows;
    }
    pub fn job(&self) -> &Job {
        &self.job
    }
    fn preview(&self, fills: &[ExternalFill]) -> Result<Account> {
        let mut preview = self.image.state.account.clone();
        for item in fills {
            preview.apply(&self.job, &item.receipt, item.receipt.visible_at)?;
        }
        Ok(preview)
    }
    pub fn exposure_after(&self, fills: &[ExternalFill]) -> Result<[i64; 2]> {
        let preview = self.preview(fills)?;
        Ok(Side::BOTH.map(|s| preview.lots(s)))
    }
    pub fn initial_stop(&self, side: Side, fills: &[ExternalFill]) -> Result<f64> {
        let preview = self.preview(fills)?;
        preview.legs[side.index()]
            .position
            .as_ref()
            .and_then(|p| p.stop)
            .context("缺少有效止损")
    }
    pub async fn trade(
        &mut self,
        bar: Bar,
        ms: i64,
        fills: Vec<ExternalFill>,
    ) -> Result<Vec<Order>> {
        let old = self.image.state.evaluated_ms;
        let receipts = fills.iter().map(|f| f.receipt.clone()).collect::<Vec<_>>();
        let step = self
            .image
            .state
            .intrabar(&self.job, &self.plan, bar, ms, &receipts)?;
        ensure!(step.cancelled.is_empty(), "存在未经交易所确认的撤单");
        let orders = step.orders.clone();
        self.trader
            .record_trade(&self.image, bar, step, fills, old)
            .await?;
        Ok(orders)
    }
    pub async fn advance(&mut self, bar: Bar, fills: Vec<ExternalFill>) -> Result<Vec<Order>> {
        let receipts = fills.iter().map(|f| f.receipt.clone()).collect::<Vec<_>>();
        let step = self
            .image
            .state
            .advance(&self.job, &self.plan, bar, &receipts)?;
        ensure!(step.cancelled.is_empty(), "存在未经交易所确认的撤单");
        self.digest.push(bar);
        self.image.history = self.digest.hex();
        let orders = step.orders.clone();
        let _lock = self.trader.store.execution_guard().await?;
        self.trader
            .ledger
            .stream(
                &self.image,
                &self.trader.view(&self.image),
                &[(bar, step, fills)],
            )
            .await?;
        Ok(orders)
    }
}
