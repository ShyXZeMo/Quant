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
    book: crate::exchange::PaperBook,
    decision: Option<(Bar, crate::engine::Equity)>,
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
        Self::warm(trader, job)
    }
    /// Warm with verified native candles, then switch the empty execution
    /// clock at their common boundary. No sub-minute history is invented.
    pub async fn ordered(trader: Trader, job: Job, step: u32) -> Result<Self> {
        let previous = trader.ledger.previous().await?;
        let mut s = Self::warm(trader, job)?;
        s.plan.validate_interval(step)?;
        ensure!(s.last() % i64::from(step) == 0, "起始时间与采样边界不同");
        s.job.data.interval_secs = step;
        s.image.state.retime(step);
        s.image.scope = s.trader.scope(&s.job)?;
        if let Some(old) = previous {
            ensure!(
                s.trader.key.environment == "paper"
                    && old.scope == s.image.scope
                    && old.paused_at.is_none(),
                "执行依据已变更或尚待对账，无法恢复原任务"
            );
            // Nothing in the disconnected interval may be turned into
            // historical fills. Re-prime indicators, retain risk and cash.
            let prev = old.state;
            ensure!(
                prev.account.orders().next().is_none()
                    && Side::BOTH
                        .into_iter()
                        .all(|side| prev.account.lots(side) == 0)
                    && !prev.account.liquidating,
                "逐笔中断时仍有持仓或委托，无法推测成交，请保留原流水并新建模拟任务"
            );
            ensure!(
                prev.last.is_some_and(|b| b.ts <= s.last())
                    && prev.evaluated_ms.is_none_or(|at| at < s.last() * 1000),
                "恢复时点早于账本最新行情"
            );
            let state = &mut s.image.state;
            state.account = prev.account;
            state.orders = prev.orders;
            state.signals = prev.signals;
            state.cancelled = prev.cancelled;
            state.samples = prev.samples;
        }
        Ok(s)
    }
    fn warm(trader: Trader, job: Job) -> Result<Self> {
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
            book: Default::default(),
            decision: None,
        })
    }

    pub(crate) fn risk_only(&mut self, blocked: bool) {
        self.image.state.set_risk_only(blocked);
    }

    /// Only for a local intent positively known never to have reached the
    /// exchange. Record the cancellation without revaluing cash.
    pub(crate) async fn skip_unsent(&mut self, order: &Order) -> Result<()> {
        let (bar, point) = self.decision.as_ref().context("缺少未发送委托的决策")?;
        let state = &mut self.image.state;
        let leg = &mut state.account.legs[order.side.index()];
        ensure!(
            order.action.increase() && order.filled == 0 && leg.order.as_ref() == Some(order),
            "只允许跳过未发送且未成交的增仓委托"
        );
        leg.order = None;
        state.cancelled += 1;
        let step = crate::engine::Step {
            observed_ms: state.evaluated_ms,
            orders: vec![],
            fills: vec![],
            signal: None,
            cancelled: vec![order.id],
            point: point.clone(),
        };
        self.trader
            .record_trade(&self.image, *bar, step, vec![], None)
            .await
    }

    pub(crate) async fn flush_funding(&mut self, through: i64) -> Result<()> {
        self.trader
            .flush_funding(&mut self.image, self.job.instrument.units(), through)
            .await
    }
    pub(crate) fn use_funding(&mut self, feed: crate::market::funding::Feed) -> Result<()> {
        self.trader.ledger.funding.connect(&self.trader.key, feed)
    }
    pub fn last(&self) -> i64 {
        self.image.state.last.expect("initialized").ts
    }
    pub(crate) fn append_interest(&mut self, rows: Vec<crate::market::OpenInterest>) -> Result<()> {
        crate::market::OpenInterest::append(&mut self.job.data.open_interest, rows)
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
        self.trader.ledger.funding.account(
            &mut self.image.state.account,
            self.job.instrument.units(),
            ms / 1000,
        )?;
        let old = self.image.state.evaluated_ms;
        let receipts = fills.iter().map(|f| f.receipt.clone()).collect::<Vec<_>>();
        let step = self
            .image
            .state
            .intrabar(&self.job, &self.plan, bar, ms, &receipts)?;
        ensure!(step.cancelled.is_empty(), "存在未经交易所确认的撤单");
        if !step.orders.is_empty() {
            self.decision = Some((bar, step.point.clone()));
        }
        let orders = step.orders.clone();
        self.trader
            .record_trade(&self.image, bar, step, fills, old)
            .await?;
        Ok(orders)
    }
    /// Every ordered execution print is eligible for the paper matcher.
    /// Only the evaluator is throttled. A newly submitted order cannot
    /// consume the print that caused it, including equal exchange times.
    pub(crate) fn paper_fills(
        &self,
        bar: Bar,
        ms: i64,
        volume: Option<f64>,
        id: u64,
    ) -> Result<Vec<ExternalFill>> {
        ensure!(
            self.trader.key.environment == "paper",
            "实盘不能使用模拟成交"
        );
        let rows = self
            .book
            .fill(&self.image.state.account, &self.job, bar, ms, volume)?;
        Ok(rows
            .into_iter()
            .map(|receipt| ExternalFill {
                id: format!("paper_{}_{}_{}", receipt.order_id, ms, id),
                receipt,
            })
            .collect())
    }
    fn track(&mut self, ms: i64, orders: &[Order]) {
        self.book.track(&self.image.state.account, ms, orders)
    }
    pub async fn print(
        &mut self,
        bar: Bar,
        signal: Option<Bar>,
        ms: i64,
        fills: Vec<ExternalFill>,
    ) -> Result<Vec<Order>> {
        if signal.is_none() && fills.is_empty() {
            self.flush_funding(ms / 1000).await?;
            return Ok(vec![]);
        }
        self.trader.ledger.funding.account(
            &mut self.image.state.account,
            self.job.instrument.units(),
            ms / 1000,
        )?;
        let receipts = fills.iter().map(|r| r.receipt.clone()).collect::<Vec<_>>();
        let old = self.image.state.evaluated_ms;
        let step = if let Some(signal) = signal {
            self.image
                .state
                .ordered(&self.job, &self.plan, [bar, signal], ms, &receipts)?
        } else {
            self.image.state.receive(&self.job, bar, ms, &receipts)?
        };
        ensure!(
            self.trader.key.environment == "paper" || step.cancelled.is_empty(),
            "存在未经交易所确认的撤单"
        );
        if !step.orders.is_empty() {
            self.decision = Some((bar, step.point.clone()));
        }
        let orders = step.orders.clone();
        self.track(ms, &orders);
        self.trader
            .record_trade(&self.image, bar, step, fills, old)
            .await?;
        Ok(orders)
    }
    pub(crate) fn set_signals(&mut self, rows: Vec<Bar>) {
        self.job.data.signal_bars = rows.into();
    }
    pub async fn advance(&mut self, bar: Bar, fills: Vec<ExternalFill>) -> Result<Vec<Order>> {
        self.advance_on(bar, self.job.data.signal(bar)?, fills)
            .await
    }
    pub async fn advance_on(
        &mut self,
        mut bar: Bar,
        signal: Bar,
        fills: Vec<ExternalFill>,
    ) -> Result<Vec<Order>> {
        // An adapter may carry a historical rate in a live price frame.
        // Never let the ordinary mark-to-market path debit a private account.
        if self.trader.key.environment == "recorded" {
            bar.funding_bps = None;
        }
        let receipts = fills.iter().map(|f| f.receipt.clone()).collect::<Vec<_>>();
        let unit = self.job.instrument.units();
        self.trader
            .ledger
            .funding
            .account(&mut self.image.state.account, unit, bar.ts)?;
        // A delayed close can already see a receipt filled *after* its
        // cutoff. Replay only the eligible receipts on a private copy.
        let at_cutoff = if crate::market::funding::boundary(bar.ts)
            && fills.iter().any(|f| f.receipt.at > bar.ts)
        {
            let prior = fills
                .iter()
                .filter(|f| f.receipt.at <= bar.ts)
                .cloned()
                .collect::<Vec<_>>();
            Some(self.preview(&prior)?)
        } else {
            None
        };
        let step = if (signal.liquidity_lots == Some(0) && signal.volume == 0.)
            || (bar.liquidity_lots == Some(0) && bar.volume == 0.)
        {
            self.image
                .state
                .idle(&self.job, &self.plan, bar, signal, &receipts)?
        } else {
            self.image
                .state
                .advance_on(&self.job, &self.plan, bar, signal, &receipts)?
        };
        ensure!(
            self.trader.key.environment == "paper" || step.cancelled.is_empty(),
            "存在未经交易所确认的撤单"
        );
        // Existing receipts are applied before funding. A new order at the
        // close is not a position and must not enter the signed snapshot.
        self.trader.ledger.funding.capture_account(
            at_cutoff.as_ref().unwrap_or(&self.image.state.account),
            unit,
            bar,
        );
        self.track(bar.ts * 1000, &step.orders);
        self.digest.push(bar);
        self.image.history = self.digest.hex();
        if !step.orders.is_empty() {
            self.decision = Some((bar, step.point.clone()));
        }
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

#[cfg(test)]
mod funding_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage::Store, strategy::Timing};
    #[tokio::test]
    async fn ordered_restart_keeps_flat_paper_cash_and_refuses_an_open_ledger() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        job.data.bars.truncate(3);
        job.data.trade_from = job.data.bars.last().map(|b| b.ts);
        let start = || async {
            Session::ordered(
                Trader::open(&db, "test", "restart", &job, false, false).await?,
                job.clone(),
                10,
            )
            .await
        };
        let mut s = start().await?;
        s.image.state.account.cash = 17.25;
        s.image.state.account.next_id = 21;
        s.image.state.orders = 20;
        s.trader
            .ledger
            .stream(&s.image, &s.trader.view(&s.image), &[])
            .await?;
        drop(s);
        let s = start().await?;
        assert_eq!(s.image.state.account.cash, 17.25);
        assert_eq!(s.image.state.account.next_id, 21);
        assert_eq!(s.image.state.orders, 20);
        drop(s);
        let other = Trader::open(&db, "test", "restart", &job, false, false).await?;
        assert!(Session::ordered(other, job, 60).await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn recovery_needs_new_confirmations_and_cancels_only_an_unsent_intent() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let db = Store::open(folder.path()).await?;
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        job.strategy.period_secs = 180;
        job.strategy.timing = Timing::Intrabar;
        job.strategy.first = false;
        job.strategy.confirm_samples = 2;
        job.strategy.warmup = 1;
        job.strategy.clean_warmup = 0;
        job.data.bars.truncate(3);
        let start = job.data.bars.last().unwrap().ts;
        job.data.trade_from = Some(start);
        let lot = job.instrument.units();
        let trader = Trader::open(&db, "test", "recovery", &job, false, false).await?;
        let mut session = Session::ordered(trader, job, 10).await?;
        let bar = Bar {
            ts: start,
            open: 100.,
            high: 101.,
            low: 100.,
            close: 101.,
            volume: lot,
            ..Default::default()
        };
        let ms = start * 1000 + 100;
        // Break any positive streak already present in warm-up data.
        session.risk_only(true);
        session.risk_only(false);
        assert!(session.print(bar, Some(bar), ms, vec![]).await?.is_empty());
        session.risk_only(true);
        for n in 1..4 {
            assert!(
                session
                    .print(bar, Some(bar), ms + n, vec![])
                    .await?
                    .is_empty()
            );
        }
        session.risk_only(false);
        assert!(
            session
                .print(bar, Some(bar), ms + 4, vec![])
                .await?
                .is_empty()
        );
        let orders = session.print(bar, Some(bar), ms + 5, vec![]).await?;
        assert_eq!(orders.len(), 1);
        let before = session.image.state.cancelled;
        session.skip_unsent(&orders[0]).await?;
        assert!(session.skip_unsent(&orders[0]).await.is_err());
        assert_eq!(session.image.state.cancelled, before + 1);
        assert!(session.paper_fills(bar, ms + 6, Some(lot), 1)?.is_empty());
        assert_eq!(session.exposure_after(&[])?, [0, 0]);
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM decisions WHERE json_array_length(step,'$.cancelled')=1",
        )
        .fetch_one(&session.trader.ledger.db)
        .await?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn ordered_same_ms_receipts_advance_independently_of_signal_clock() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let db = Store::open(folder.path()).await?;
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        job.strategy.period_secs = 180;
        job.strategy.timing = Timing::Intrabar;
        job.strategy.first = true;
        job.strategy.warmup = 1;
        job.strategy.clean_warmup = 0;
        job.data.bars.truncate(3);
        let start = job.data.bars.last().unwrap().ts;
        job.data.trade_from = Some(start);
        let lot = job.instrument.units();
        let trader = Trader::open(&db, "test", "two_ticks", &job, false, false).await?;
        let mut session = Session::ordered(trader, job.clone(), 10).await?;
        let bar = Bar {
            ts: start,
            open: 100.,
            high: 101.,
            low: 100.,
            close: 101.,
            volume: lot,
            ..Default::default()
        };
        let ms = start * 1000 + 900;
        let orders = session.print(bar, Some(bar), ms, vec![]).await?;
        assert_eq!(orders.len(), 1);
        assert_eq!(session.exposure_after(&[])?, [0, 0]);
        for id in 1..=3 {
            let fills = session.paper_fills(bar, ms, Some(lot), id)?;
            assert_eq!(fills.len(), 1);
            assert!(session.print(bar, None, ms, fills).await?.is_empty());
        }
        assert_eq!(session.exposure_after(&[])?, [3, 0]);
        assert_eq!(session.last(), start);
        assert_eq!(session.image.state.samples, 3);
        let seen: Vec<i64> = sqlx::query_scalar(
            "SELECT json_extract(step,'$.observed_ms') FROM decisions ORDER BY ts",
        )
        .fetch_all(&session.trader.ledger.db)
        .await?;
        assert_eq!(seen, vec![ms; 4]);
        let close = Bar {
            ts: start + 10,
            ..bar
        };
        session.advance(close, vec![]).await?;
        assert_eq!(session.last(), start + 10);
        drop(session);
        let trader = Trader::open(&db, "test", "two_ticks", &job, false, false).await?;
        assert!(Session::ordered(trader, job, 10).await.is_err());
        Ok(())
    }
}
