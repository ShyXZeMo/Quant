//! Follow a saved signal graph. Warm-up has no account adapter. Active paper
//! and connected sessions then consume exactly the same ordered observations.
pub(super) mod markets;
use super::{
    accounts::Account,
    calibration::feed,
    calibration::online::{Clock, Close, Live},
    connected,
    dispatch::{Protection, Runner},
    inputs::stream::Basket,
    paper::Task,
    recovery::{self, Recovery},
    replay::Research,
    tape::Source,
    ticks,
};
use crate::{
    domain::{Bar, Instrument, fingerprint},
    engine::{
        Step,
        layered::{
            Decisions,
            stream::{Edge, Flow, Paper, Portfolio, Report, Trade},
        },
    },
    exchange::{
        private::{Guards, PositionMode},
        public::trades::Print,
    },
    market::policy::{Evaluation, Trigger},
    storage::Store,
    trading::{ExternalFill, Identity, LayeredBook, simulated_receipts},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use markets::Markets;
use tokio::time::{Duration, Instant, sleep, timeout};

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}
async fn until(at: i64) {
    let delta = at - now_ms();
    if delta > 0 {
        sleep(Duration::from_millis(delta as u64)).await
    }
}

enum Broker<'a> {
    Paper(Paper),
    Connected {
        runner: Box<Runner<'a>>,
        guards: Guards,
    },
}
impl Broker<'_> {
    /// The broker may wait for more volume or return a single confirmed
    /// report. It never advances a strategy, wallet or another leg itself.
    async fn execute(
        &mut self,
        contract: &Instrument,
        d: &Decisions<'_>,
        portfolio: &Portfolio,
        recovery: &mut Recovery,
    ) -> Result<Option<(Report, Vec<ExternalFill>)>> {
        for (i, t) in portfolio.pending() {
            let f = portfolio.leg(i);
            match self {
                Self::Paper(p) => {
                    if let Some(r) = p.immediate(d, f)? {
                        return Ok(Some((r, vec![])));
                    }
                }
                Self::Connected { runner, guards } => {
                    if !runner.task.current(runner.db).await? {
                        return Ok(None);
                    }
                    ensure!(
                        now_ms() >= (t.visible * 1e3).floor() as i64,
                        "委托请求早于可见时钟"
                    );
                    let fills = runner
                        .submit_layered(contract, d, portfolio, i, guards, recovery)
                        .await?;
                    let actual = fills.iter().map(|r| r.receipt.clone()).collect::<Vec<_>>();
                    let report = f.exchange_report(d, &actual, now_ms() as f64 / 1e3)?;
                    return Ok(Some((report, fills)));
                }
            }
        }
        Ok(None)
    }
    fn protection<'a>(
        &'a self,
        contract: &'a Instrument,
        d: &Decisions<'_>,
        flow: &Portfolio,
    ) -> Option<Protection<'a>> {
        match self {
            Self::Connected { runner, guards } => Some(Protection {
                runner,
                guards,
                instrument: contract,
                mode: PositionMode::required(d.cfg.hedge),
                expected: flow.positions(),
            }),
            _ => None,
        }
    }
    fn local(&self) -> Option<&Paper> {
        if let Self::Paper(p) = self {
            Some(p)
        } else {
            None
        }
    }
}

struct Session<'a> {
    flow: Portfolio,
    book: LayeredBook,
    contract: Instrument,
    d: Decisions<'a>,
    broker: Broker<'a>,
    evaluation: Evaluation,
    signals: Trigger,
    prices: Trigger,
    // Orders created while observing the very first print in close()
    // must wait for the next execution print, even at the same timestamp.
    boundary_sequence: Option<u64>,
    recovery: Recovery,
    basket: Option<Basket>,
}

impl Session<'_> {
    fn permission(&mut self, ms: i64) {
        self.d.risk_only = self.recovery.blocked(ms, recovery::ENTRY_MS);
        self.d.pulse_after_ms = self.recovery.fence();
        self.d.admission_after_ms =
            Some((now_ms() - recovery::ENTRY_MS).max(self.recovery.fence().unwrap_or_default()));
        if self.d.risk_only {
            self.recovery.skip(self.flow.forget_queued());
        }
    }
    fn record_skips(&mut self, edges: &[Edge]) {
        self.recovery.skip(
            edges
                .iter()
                .filter(|e| matches!(e,Edge::Admit(r) if self.d.entry_blocked(&r.entry)))
                .count() as u64,
        );
    }
    fn tick(&self, at: f64) -> Bar {
        let price = self.flow.primary.quote;
        Bar {
            ts: at as i64,
            open: price,
            high: price,
            low: price,
            close: price,
            mark: Some(self.flow.primary.mark),
            visible_at: Some(at.ceil() as i64),
            ..Default::default()
        }
    }

    async fn save(
        &mut self,
        live: &Clock<'_>,
        bar: Bar,
        steps: Vec<Step>,
        receipts: Vec<ExternalFill>,
    ) -> Result<()> {
        let mut rows = Vec::with_capacity(steps.len());
        let mut receipts = receipts;
        for step in steps {
            let fills = if self.broker.local().is_some() {
                simulated_receipts(&step)
            } else if step.fills.is_empty() {
                vec![]
            } else {
                std::mem::take(&mut receipts)
            };
            rows.push((bar, step, fills));
        }
        ensure!(receipts.is_empty(), "交易所成交尚未入账");
        self.book
            .save(
                &self.d,
                &self.flow,
                self.broker.local(),
                live.evidence(),
                &rows,
            )
            .await
    }

    /// Persist an intent before submission. Only a complete receipt or a
    /// simulated print window can advance the live basket to another leg.
    async fn settle(&mut self, live: &Clock<'_>, bar: Bar, mut steps: Vec<Step>) -> Result<()> {
        if steps.is_empty() {
            return Ok(());
        }
        let mut receipts = vec![];
        loop {
            self.save(live, bar, steps, receipts).await?;
            let result = self
                .broker
                .execute(&self.contract, &self.d, &self.flow, &mut self.recovery)
                .await;
            let (report, external) = match result {
                Ok(Some(done)) => done,
                Ok(None) => break,
                Err(e) if e.is::<recovery::Expired>() => {
                    let (_, t) = self
                        .flow
                        .pending()
                        .into_iter()
                        .next()
                        .context("没有未发送的委托")?;
                    let ms = (t.visible * 1000.).round() as i64;
                    if e.is::<crate::exchange::private::ReadUnavailable>() {
                        self.recovery
                            .begin("开仓检查", "账户只读查询中断", ms)
                            .await;
                    }
                    steps = vec![self.flow.skip_unsent(&self.d, t.order.id)?];
                    self.recovery.expired("分仓委托", ms).await;
                    receipts = vec![];
                    continue;
                }
                Err(e) => return Err(e),
            };
            self.permission(now_ms());
            self.book.before_report(&self.flow, self.d.lot, &external);
            receipts = external;
            steps = self.flow.accept(&self.d, report)?;
        }
        Ok(())
    }
    async fn financing(&mut self, live: &Clock<'_>, ms: i64) -> Result<()> {
        if self
            .book
            .apply_funding(&self.d, &mut self.flow, ms / 1000)?
        {
            self.book
                .save(
                    &self.d,
                    &self.flow,
                    self.broker.local(),
                    live.evidence(),
                    &[],
                )
                .await?;
        }
        Ok(())
    }
    async fn marks(&mut self, live: &mut Clock<'_>, markets: &mut Markets, to: i64) -> Result<()> {
        let mut rows = markets
            .execution
            .raw
            .marks_through(to)?
            .into_iter()
            .map(|m| (m, false))
            .collect::<Vec<_>>();
        let shared = markets.signal.is_none();
        if let Some(signal) = &mut markets.signal {
            rows.extend(signal.raw.marks_through(to)?.into_iter().map(|m| (m, true)));
            rows.sort_by_key(|(m, _)| m.ms);
        }
        let check = self.broker.protection(&self.contract, &self.d, &self.flow);
        markets
            .observed(&mut self.recovery, check.as_ref(), to)
            .await?;
        for (row, signal) in rows {
            if row.ms <= self.flow.primary.start * 1000 {
                continue;
            }
            self.permission(row.ms);
            self.financing(live, row.ms).await?;
            let at = row.ms as f64 / 1e3;
            let edges = if signal || shared {
                live.mark(at, row.price)?
            } else {
                vec![]
            };
            let mut steps = if signal {
                vec![]
            } else {
                self.flow.marked(&self.d, at, row.price)?
            };
            if steps.is_empty() {
                self.record_skips(&edges);
                for e in edges {
                    steps.extend(self.flow.edge(&self.d, at, e)?);
                }
            }
            steps.extend(self.flow.timeout(&self.d, at)?);
            if !steps.is_empty() {
                self.settle(live, self.tick(at), steps).await?;
                ensure!(
                    self.flow.stats().maintenance_calls == 0,
                    "模拟维持保证金不足，结束执行"
                );
            }
        }
        Ok(())
    }
    async fn trade(
        &mut self,
        live: &mut Clock<'_>,
        p: Print,
        bar: Bar,
        first: bool,
        signal: bool,
        shared: bool,
    ) -> Result<()> {
        self.permission(p.ms);
        self.financing(live, p.ms).await?;
        let at = p.ms as f64 / 1000.;
        let before = if first && shared {
            self.boundary_sequence
                .take()
                .unwrap_or(self.flow.primary.sequence)
        } else {
            self.flow.primary.sequence
        };
        let mut actions = vec![];
        if !signal && (first || !shared || self.evaluation.intrabar()) {
            self.flow.quote(p.price);
        }
        if shared || signal {
            let mut edges = if live.opened() {
                vec![]
            } else {
                live.opening(at, p.price)?
            };
            if self.evaluation.intrabar() {
                let mut due = self.signals.due(self.evaluation, p.ms);
                let mut preview = None;
                if due && let Some(basket) = &mut self.basket {
                    let check = self.broker.protection(&self.contract, &self.d, &self.flow);
                    preview = self
                        .recovery
                        .attempt(
                            "独立信号逐笔",
                            p.ms,
                            check.as_ref(),
                            basket.sample(bar, live.last() * 1000, p.ms, false),
                        )
                        .await?
                        .flatten();
                    due = preview.is_some();
                    self.recovery.inputs(due, p.ms).await;
                    self.permission(p.ms);
                }
                live.signal_bar(preview);
                edges.extend(live.print(at, bar, due)?);
            }
            self.record_skips(&edges);
            for mut edge in edges {
                if signal {
                    self.account_prices(&mut edge, self.flow.primary.quote, self.flow.primary.mark);
                }
                actions.extend(self.flow.edge(&self.d, at, edge)?);
            }
        }
        actions.extend(self.flow.timeout(&self.d, at)?);
        if !signal
            && let Broker::Paper(paper) = &mut self.broker
            && self.flow.legs().any(|f| f.pending.is_some())
        {
            actions.extend(self.flow.print(
                &self.d,
                paper,
                Trade {
                    micros: p.ms * 1000,
                    price: p.price,
                    units: p.volume,
                    first,
                },
                before,
            )?);
        }
        if !signal && self.prices.due(self.evaluation, p.ms) {
            if let Some(end) = self.flow.missing_close(&self.d, at as i64, p.price) {
                let check = self.broker.protection(&self.contract, &self.d, &self.flow);
                let prior = self
                    .recovery
                    .read("回踩历史", p.ms, check.as_ref(), || {
                        markets::historical_close(&self.contract, end)
                    })
                    .await?;
                self.permission(p.ms);
                self.flow.before_start(end, prior)?;
            }
            actions.extend(self.flow.intrabar(
                &self.d,
                at,
                p.price,
                live.last() + i64::from(self.d.cfg.context.interval),
            )?);
        }
        if !actions.is_empty() {
            let mut bar = self.tick(at);
            bar.open = p.price;
            bar.low = p.price;
            bar.high = p.price;
            bar.close = p.price;
            bar.volume = p.volume;
            self.settle(live, bar, actions).await?;
        }
        Ok(())
    }
    fn account_prices(&self, edge: &mut Edge, price: f64, mark: f64) {
        if let Edge::Admit(r) = edge {
            r.entry.quote = price;
            r.entry.mark = mark;
            r.stop = self.contract.round_price(r.stop, r.entry.side > 0);
        }
    }
    async fn close(&mut self, live: &mut Clock<'_>, markets: &mut Markets) -> Result<()> {
        let step = i64::from(self.d.cfg.context.interval);
        let end = live.last() + step;
        let check = self.broker.protection(&self.contract, &self.d, &self.flow);
        let (execution, observed, held) = markets
            .close_windows(&mut self.recovery, check.as_ref(), end, step)
            .await?;
        let shared = markets.signal.is_none();
        let boundary = markets
            .signal
            .as_ref()
            .unwrap_or(&markets.execution)
            .next
            .filter(|p| p.ms == end * 1000);
        let formula = if let Some(basket) = &mut self.basket {
            loop {
                if let Some(value) = self
                    .recovery
                    .attempt(
                        "独立信号采样",
                        end * 1000,
                        check.as_ref(),
                        basket.sample(observed.bar, (end - step) * 1000, end * 1000, true),
                    )
                    .await?
                {
                    break value;
                }
            }
        } else {
            None
        };
        self.recovery
            .inputs(self.basket.is_none() || formula.is_some(), end * 1000)
            .await;
        if let Some(selection) = self.basket.as_ref().and_then(Basket::selection) {
            self.recovery.selected(selection, end * 1000).await;
        }
        live.signal_bar(formula);
        let Close {
            mut bar,
            mut first,
            mut edges,
        } = live
            .close(observed, held, &mut self.recovery, check.as_ref())
            .await?;
        if !shared {
            bar = execution.bar;
            first = execution.first;
        }
        if let Some(at) = self.flow.missing_close(&self.d, bar.ts, bar.close) {
            let price = self
                .recovery
                .read("回踩历史", end * 1000, check.as_ref(), || {
                    markets::historical_close(&self.contract, at)
                })
                .await?;
            self.flow.before_start(at, price)?;
        }
        if now_ms() >= bar.ts * 1000 + recovery::ENTRY_MS {
            self.recovery
                .begin("收盘补读", "已过开仓期限", bar.ts * 1000)
                .await;
        }
        self.permission(bar.ts * 1000);
        let end = bar.ts as f64;
        // A print stamped exactly at the close can interrupt a waiting
        // exit. Later prints must not influence the preceding close.
        if let Some(p) = boundary {
            ensure!(p.ms == bar.ts * 1000, "首笔成交不在收盘边界");
            if shared {
                self.boundary_sequence = Some(self.flow.primary.sequence);
            }
            edges.extend(live.opening(end, p.price)?);
        }
        self.record_skips(&edges);
        if !shared {
            for edge in &mut edges {
                self.account_prices(edge, bar.close, bar.mark.unwrap());
            }
        }
        // Independent main-frame exits are timestamped one millisecond
        // after the sample quote. Respect this ordering at a shared close.
        let mut later = vec![];
        edges.retain(|e| match e {
            Edge::Release { at, .. } if *at > end => {
                later.push(e.clone());
                false
            }
            _ => true,
        });
        ensure!(
            self.flow.primary.last_close + step == bar.ts,
            "执行平台采样没有连续收盘"
        );
        self.book.financing(&self.d, &mut self.flow, bar)?;
        let mut steps = if bar.volume == 0. && first == end {
            self.flow.idle(&self.d, end, bar.mark(), None, edges)?
        } else {
            self.flow.sample(
                &self.d,
                [end, bar.close, first, bar.open],
                bar.mark.context("缺少收盘标记价格")?,
                None,
                edges,
            )?
        };
        for e in later {
            let Edge::Release { at, .. } = e else {
                unreachable!()
            };
            ensure!(
                at <= end + 0.0011 && at <= now_ms() as f64 / 1000.,
                "参照退出超出已观察时间"
            );
            steps.extend(self.flow.edge(&self.d, at, e)?);
        }
        if self.flow.positions() != [0, 0] && self.flow.legs().all(|f| f.pending.is_none()) {
            let check = self.broker.protection(&self.contract, &self.d, &self.flow);
            self.recovery
                .audit(check.as_ref(), bar.ts * 1000, !self.recovery.active())
                .await?;
        }
        self.settle(live, bar, steps).await?;
        let check = self.broker.protection(&self.contract, &self.d, &self.flow);
        markets
            .caught_up(&mut self.recovery, check.as_ref(), bar.ts, step)
            .await?;
        ensure!(
            self.flow.stats().maintenance_calls == 0,
            "模拟维持保证金不足，结束执行"
        );
        Ok(())
    }
}

pub(super) fn verify_contract(
    inst: &Instrument,
    cfg: &crate::strategy::layers::Market,
) -> Result<()> {
    ensure!(
        inst.symbol == cfg.contract
            && inst.exchange == cfg.venue
            && (inst.tick_size - cfg.tick_size).abs() <= cfg.tick_size * 1e-8
            && (inst.units() - cfg.lot_size).abs() <= cfg.lot_size * 1e-8,
        "交易所合约精度与精细撮合不一致，请核对价格最小变动和每手数量"
    );
    Ok(())
}

pub(super) async fn execute(
    db: &Store,
    task: &Task,
    access: &Access,
    account: Account,
    run: Research,
) -> Result<()> {
    if !task.current(db).await? {
        return Ok(());
    }
    let mut recovery = Recovery::new(db, task, &run.exchange);
    let contract = recovery
        .prepare("合约规格", || {
            Source::Public.instrument(&run.exchange, &run.symbol)
        })
        .await?;
    let mut live = Live::prepare(db, &task.workspace, &run).await?;
    let runtime = run.execution_clock(&live.program().plan.strategy);
    let signal = if run.signal_exchange() == run.exchange {
        contract.clone()
    } else {
        recovery
            .prepare("信号合约规格", || {
                Source::Public.instrument(run.signal_exchange(), &run.symbol)
            })
            .await?
    };
    let cfg = live.bind_markets(&signal, &contract, run.signal_mode())?;
    let m = &cfg.context;
    verify_contract(&contract, m)?;
    let step = i64::from(m.interval);
    let d = Decisions::streaming(&cfg)?;
    let key = Identity {
        workspace: task.workspace.clone(),
        account: format!("desk-{}", task.id),
        exchange: run.exchange.clone(),
        symbol: run.symbol.clone(),
        environment: if task.remote { "recorded" } else { "paper" }.into(),
    };
    let mut book = LayeredBook::open(db, key, fingerprint(&run)?).await?;
    // Catch up in isolation. A user's previously trained model is not a
    // license to replay its pre-activation positions into a new account.
    let end = (Utc::now().timestamp() - 2) / step * step;
    while recovery
        .preparing("精细分仓预热", Box::pin(live.warm(end)))
        .await?
        .is_none()
    {}
    if !task.current(db).await? {
        return Ok(());
    }
    let group = run.selected()?;
    let mut basket = recovery
        .prepare("策略独立行情", || {
            Basket::new(&group, &signal, m.interval)
        })
        .await?;
    let mut markets = recovery
        .prepare("逐笔订阅", || {
            Markets::new(&contract, &signal, m.interval)
        })
        .await?;
    let broker = if task.remote {
        let runner = connected::runner(db, task, access, account, &run, m.leverage).await?;
        runner
            .prepare_settings(
                &run.symbol,
                PositionMode::required(cfg.hedge),
                m.leverage,
                d.cfg.costs.simulation.capital,
            )
            .await?;
        Broker::Connected {
            runner: Box::new(runner),
            guards: Guards::default(),
        }
    } else {
        Broker::Paper(Paper::new(runtime.matching))
    };
    if !task.preparing(db, "aligning").await? {
        return Ok(());
    }
    let (start, mut flow) = loop {
        let start = markets.start(step);
        if let Some(flow) = recovery
            .preparing(
                "精细分仓启动采样",
                Box::pin(activate(&d, &mut live, &mut markets, &contract, start)),
            )
            .await?
        {
            break (start, flow);
        }
        markets = recovery
            .prepare("逐笔重订阅", || {
                Markets::new(&contract, &signal, m.interval)
            })
            .await?;
        basket = recovery
            .prepare("策略独立行情", || {
                Basket::new(&group, &signal, m.interval)
            })
            .await?;
    };
    recovery.resume(None, now_ms()).await?;
    if !task.current(db).await? {
        return Ok(());
    }
    book.restore(&mut flow).await?;
    if let Broker::Connected { runner, .. } = &broker {
        runner
            .verify_settings(
                &run.symbol,
                PositionMode::required(cfg.hedge),
                m.leverage,
                d.cfg.costs.simulation.capital,
            )
            .await?;
    }
    if now_ms() >= (start + step.max(15)) * 1000 {
        recovery
            .begin(
                "启动复核",
                "复核期间产生积压，先补读再等待新信号",
                start * 1000,
            )
            .await;
    }
    if !task
        .activate(
            db,
            Some(if recovery.active() {
                "recovering"
            } else {
                "streaming"
            }),
        )
        .await?
    {
        return Ok(());
    }
    book.use_funding(match &broker {
        Broker::Connected { runner, .. } => super::funding::connected(&contract, runner)?,
        Broker::Paper(_) => super::funding::start(&contract),
    })?;
    let mut live = live.clock()?;
    book.save(&d, &flow, broker.local(), live.evidence(), &[])
        .await?;
    let mut session = Session {
        recovery,
        basket,
        book,
        flow,
        d,
        contract,
        broker,
        evaluation: runtime.evaluation,
        signals: Trigger::default(),
        prices: Trigger::default(),
        boundary_sequence: None,
    };
    Box::pin(follow(db, task, &mut session, &mut live, &mut markets)).await
}

async fn activate(
    d: &Decisions<'_>,
    live: &mut Live,
    markets: &mut Markets,
    contract: &Instrument,
    start: i64,
) -> Result<Portfolio> {
    let step = i64::from(d.cfg.context.interval);
    let (previous, mark, signal_mark) = markets.align(start, step).await?;
    let lookback = if d.cfg.pullback_rules.is_empty() {
        0
    } else {
        i64::from(d.cfg.allocation.lookback_secs)
    };
    let (seed, rows) = tokio::try_join!(
        live.arm(start, signal_mark),
        feed::prior(contract, start, step, lookback, previous)
    )?;
    let start_mark = if markets.signal.is_none() { seed } else { mark };
    Portfolio::new(d, Flow::new(d, start, start_mark, rows)?)
}

async fn follow(
    db: &Store,
    task: &Task,
    s: &mut Session<'_>,
    live: &mut Clock<'_>,
    markets: &mut Markets,
) -> Result<()> {
    let mut checked = Instant::now();
    loop {
        if checked.elapsed() >= Duration::from_millis(400) {
            if !task.current(db).await? {
                return Ok(());
            }
            checked = Instant::now();
        }
        if ready(s, live, markets).await? {
            if !task.current(db).await? {
                return Ok(());
            }
            finish(s, live, markets).await?;
            if !s.recovery.active() && !task.feed(db, Some("streaming")).await? {
                return Ok(());
            }
        }
    }
}

async fn ready(s: &mut Session<'_>, live: &mut Clock<'_>, markets: &mut Markets) -> Result<bool> {
    let step = i64::from(s.d.cfg.context.interval);
    let end = (live.last() + step) * 1000;
    let check = s.broker.protection(&s.contract, &s.d, &s.flow);
    markets
        .poll(&mut s.recovery, check.as_ref(), end / 1000)
        .await?;
    if let Some((p, signal)) = markets.next() {
        if p.ms >= end {
            until(end + ticks::CLOSE_LAG_MS).await;
            return Ok(true);
        }
        ensure!(
            p.ms >= live.last() * 1000,
            "收盘后收到上一周期的成交，需重新校验"
        );
        until(p.ms).await;
        s.marks(live, markets, p.ms).await?;
        let shared = markets.signal.is_none();
        let b = if signal {
            markets.signal.as_mut().unwrap()
        } else {
            &mut markets.execution
        };
        let first = b.first.is_none();
        b.next = None;
        b.push(p, end / 1000)?;
        s.trade(live, p, b.forming(p.ms)?, first, signal, shared)
            .await?;
    } else if !markets.awaiting_link() {
        // An interrupted stream can still deliver missing trades. Do not
        // run timeout or mark-based actions past an unverified gap.
        let mut clock = now_ms().min(end - 1);
        if let Some(next) = std::iter::once(&markets.execution)
            .chain(&markets.signal)
            .filter_map(|s| s.next.map(|p| p.ms))
            .min()
        {
            clock = clock.min(next);
        }
        if live.opened() {
            s.marks(live, markets, clock).await?;
        }
        let at = clock as f64 / 1e3;
        let exits = s.flow.timeout(&s.d, at)?;
        if !exits.is_empty() {
            s.settle(live, s.tick(at), exits).await?;
        }
    }
    Ok(false)
}

async fn finish(s: &mut Session<'_>, live: &mut Clock<'_>, markets: &mut Markets) -> Result<()> {
    let end = (live.last() + i64::from(s.d.cfg.context.interval)) * 1000;
    s.marks(live, markets, end - 1).await?;
    s.close(live, markets).await
}

#[cfg(test)]
pub(super) async fn verify_public_stream(live: Live, count: i64) -> Result<()> {
    let check = Box::pin(public_stream(live, count));
    if std::env::var_os("QX_PUBLIC_RECONNECT").is_some() {
        let step = std::env::var("QX_PUBLIC_STEP")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(300);
        let deadline = 105 + count as u64 * step;
        tokio::time::timeout(std::time::Duration::from_secs(deadline), check).await?
    } else {
        check.await
    }
}

#[cfg(test)]
async fn public_stream(mut live: Live, count: i64) -> Result<()> {
    // No user workspace, private client, executor or task is created.
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    if let Ok(step) = std::env::var("QX_PUBLIC_STEP") {
        live.retime(step.parse()?)?;
    }
    let runtime: crate::market::policy::Runtime = serde_json::from_value(serde_json::json!({
        "evaluation":std::env::var("QX_PUBLIC_EVALUATION").unwrap_or_else(|_|"close".into()),
        "matching":std::env::var("QX_PUBLIC_MATCHING").unwrap_or_else(|_|"trades".into())
    }))?;
    let m = &live.program().profile.execution_modules.context;
    let venue = std::env::var("QX_PUBLIC_VENUE").unwrap_or_else(|_| m.venue.clone());
    let signal = std::env::var("QX_PUBLIC_SIGNAL").unwrap_or_else(|_| venue.clone());
    let mut recovery = Recovery::default();
    let contract = recovery
        .prepare("合约规格", || {
            Source::Public.instrument(&venue, &m.contract)
        })
        .await?;
    let signal = if signal == venue {
        contract.clone()
    } else {
        recovery
            .prepare("信号合约规格", || {
                Source::Public.instrument(&signal, &m.contract)
            })
            .await?
    };
    let cfg = live.bind_markets(
        &signal,
        &contract,
        if std::env::var("QX_PUBLIC_SIGNAL").is_ok() {
            super::replay::SignalSource::Strategy
        } else {
            Default::default()
        },
    )?;
    let d = Decisions::streaming(&cfg)?;
    let m = &cfg.context;
    let step = i64::from(m.interval);
    verify_contract(&contract, m)?;
    let end = (Utc::now().timestamp() - 2) / step * step;
    while recovery
        .preparing("精细分仓预热", Box::pin(live.warm(end)))
        .await?
        .is_none()
    {}
    let (basket, mut markets, start, flow) = loop {
        let basket = if let Some(g) = &live.program().inputs {
            recovery
                .prepare("策略独立行情", || Basket::new(g, &signal, m.interval))
                .await?
        } else {
            None
        };
        let mut markets = recovery
            .prepare("逐笔订阅", || {
                Markets::new(&contract, &signal, m.interval)
            })
            .await?;
        let start = markets.start(step);
        if let Some(flow) = recovery
            .preparing(
                "精细分仓启动采样",
                Box::pin(activate(&d, &mut live, &mut markets, &contract, start)),
            )
            .await?
        {
            break (basket, markets, start, flow);
        }
    };
    recovery.resume(None, now_ms()).await?;
    assert!(
        flow.legs()
            .all(|f| f.pending.is_none() && f.active.is_none())
    );
    let key = Identity {
        workspace: "audit".into(),
        account: "audit-paper".into(),
        environment: "paper".into(),
        exchange: m.venue.clone(),
        symbol: m.contract.clone(),
    };
    let mut book = LayeredBook::open(&db, key, "clock".into()).await?;
    book.use_funding(super::funding::start(&contract))?;
    let mut s = Session {
        recovery,
        basket,
        flow,
        d,
        contract,
        book,
        broker: Broker::Paper(Paper::new(runtime.matching)),
        evaluation: runtime.evaluation,
        signals: Trigger::default(),
        prices: Trigger::default(),
        boundary_sequence: None,
    };
    let mut live = live.clock()?;
    let reconnect = std::env::var_os("QX_PUBLIC_RECONNECT").is_some();
    let gap_ms = std::env::var("QX_PUBLIC_GAP_MS")
        .ok()
        .map(|s| s.parse::<u64>())
        .transpose()?
        .unwrap_or(1550);
    ensure!(gap_ms <= 60_000, "公开订阅测试中断最多 60 秒");
    let mut interrupted_at = None;
    let mut before_rejoin = None;
    let mut missed = 0u64;
    for i in 1..=count {
        if i == 2 && reconnect {
            // Discard only this isolated reader's subscription, leaving
            // the shared public WebSocket and any other subscribers alone.
            interrupted_at = Some(now_ms());
            tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
            before_rejoin = Some(now_ms());
            markets.execution.raw.disconnect_subscriber()?;
        }
        while !ready(&mut s, &mut live, &mut markets).await? {}
        finish(&mut s, &mut live, &mut markets).await?;
        assert_eq!(s.flow.primary.last_close, start + i * step);
        assert_eq!(s.flow.primary.last_close, live.last());
        assert_eq!(s.flow.primary.samples, i as u64);
        if before_rejoin.is_some_and(|at| live.last() * 1000 <= at) {
            assert!(s.recovery.blocked(live.last() * 1000, recovery::ENTRY_MS));
            assert!(s.d.risk_only);
            missed += 1;
        }
        eprintln!(
            "verified public interval {i}, close lag {} ms",
            now_ms() - s.flow.primary.last_close * 1000
        );
    }
    if reconnect {
        let at = interrupted_at.context("需要至少两个采样窗口")?;
        ensure!(
            s.recovery.fence().is_some_and(|v| v >= at) && !s.recovery.active(),
            "未完成重连恢复"
        );
        ensure!(
            s.recovery.blocked(at, recovery::ENTRY_MS),
            "断线前的信号应失效"
        );
        let rejoined = before_rejoin.unwrap();
        let fence = s.recovery.fence().unwrap();
        ensure!(
            fence >= rejoined && s.recovery.blocked(fence, recovery::ENTRY_MS),
            "恢复复核前的行情不能入场"
        );
        ensure!(missed >= gap_ms / (step as u64 * 1000), "断线期间采样丢失");
        eprintln!(
            "verified live recovery after {at}, rejoined {rejoined}, admission after {fence}, replayed {missed} complete windows"
        );
    }
    Ok(())
}
