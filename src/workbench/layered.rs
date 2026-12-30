//! Follow a saved signal graph. Warm-up has no account adapter. Active paper
//! and connected sessions then consume exactly the same ordered observations.
pub(super) mod markets;
use super::{
    accounts::Account,
    calibration::feed,
    calibration::online::{Clock, Close, Live},
    connected,
    dispatch::Runner,
    paper::Task,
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
                        .submit_layered(contract, d, portfolio, i, guards)
                        .await?;
                    let actual = fills.iter().map(|r| r.receipt.clone()).collect::<Vec<_>>();
                    let report = f.exchange_report(d, &actual, now_ms() as f64 / 1e3)?;
                    return Ok(Some((report, fills)));
                }
            }
        }
        Ok(None)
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
}

impl Session<'_> {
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
            let Some((report, external)) = self
                .broker
                .execute(&self.contract, &self.d, &self.flow)
                .await?
            else {
                break;
            };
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
        for (row, signal) in rows {
            if row.ms <= self.flow.primary.start * 1000 {
                continue;
            }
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
                let due = self.signals.due(self.evaluation, p.ms);
                edges.extend(live.print(at, bar, due)?);
            }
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
                let prior = markets::historical_close(&self.contract, end).await?;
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
        let execution = markets.execution.finish(end, step)?;
        let shared = markets.signal.is_none();
        let observed = if let Some(s) = &mut markets.signal {
            s.finish(end, step)?
        } else {
            execution
        };
        let boundary = markets
            .signal
            .as_ref()
            .unwrap_or(&markets.execution)
            .next
            .filter(|p| p.ms == end * 1000);
        let Close {
            mut bar,
            mut first,
            mut edges,
        } = live.close(observed).await?;
        if !shared {
            bar = execution.bar;
            first = execution.first;
        }
        if let Some(at) = self.flow.missing_close(&self.d, bar.ts, bar.close) {
            let price = markets::historical_close(&self.contract, at).await?;
            self.flow.before_start(at, price)?;
        }
        ensure!(
            now_ms() < (bar.ts + step.max(15)) * 1000,
            "补读完成时采样已过期，停止推进"
        );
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
        if let Broker::Connected { runner, guards } = &self.broker
            && self.flow.positions() != [0, 0]
            && self.flow.legs().all(|f| f.pending.is_none())
        {
            runner
                .check_layered(&self.contract, self.d.cfg, &self.flow, guards)
                .await?;
        }
        self.settle(live, bar, steps).await?;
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
    let contract = Source::Public
        .instrument(&run.exchange, &run.symbol)
        .await?;
    let mut live = Live::prepare(db, &task.workspace, &run).await?;
    let runtime = run.execution_clock(&live.program().plan.strategy);
    let signal = if run.signal_exchange() == run.exchange {
        contract.clone()
    } else {
        Source::Public
            .instrument(run.signal_exchange(), &run.symbol)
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
    live.warm(end).await?;
    if !task.current(db).await? {
        return Ok(());
    }
    let mut markets = Markets::new(&contract, &signal, m.interval).await?;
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
    let start = markets.start(step);
    let mut flow = {
        let mut activation =
            std::pin::pin!(activate(&d, &mut live, &mut markets, &contract, start));
        loop {
            tokio::select! {
                result = &mut activation => break result?,
                _ = sleep(Duration::from_millis(400)) => {
                    if !task.current(db).await? {
                        return Ok(());
                    }
                }
            }
        }
    };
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
    ensure!(
        now_ms() < (start + step.max(15)) * 1000,
        "预热数据已过期，请检查网络后重试"
    );
    if !task.activate(db, Some("streaming")).await? {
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
    follow(db, task, &mut session, &mut live, &mut markets).await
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
            if !task.feed(db, Some("streaming")).await? {
                return Ok(());
            }
        }
    }
}

async fn ready(s: &mut Session<'_>, live: &mut Clock<'_>, markets: &mut Markets) -> Result<bool> {
    let step = i64::from(s.d.cfg.context.interval);
    let end = (live.last() + step) * 1000;
    markets.read().await?;
    ensure!(
        now_ms() < end + step.max(15) * 1000,
        "实时采样已过期，停止推进"
    );
    if let Some((p, signal)) = markets.next() {
        if p.ms >= end {
            // The successor proves this window complete; never use its
            // price before the observed close.
            ensure!(
                std::iter::once(&markets.execution)
                    .chain(&markets.signal)
                    .all(|b| b.next.is_some_and(|p| p.ms < end + step.max(15) * 1000)),
                "逐笔成交跨过了整个采样窗口，不能推断缺失的首价"
            );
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
pub(super) async fn verify_public_stream(mut live: Live, count: i64) -> Result<()> {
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
    let contract = Source::Public.instrument(&venue, &m.contract).await?;
    let signal = Source::Public.instrument(&signal, &m.contract).await?;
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
    live.warm((Utc::now().timestamp() - 2) / step * step)
        .await?;
    let mut markets = Markets::new(&contract, &signal, m.interval).await?;
    let start = markets.start(step);
    let flow = activate(&d, &mut live, &mut markets, &contract, start).await?;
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
    for i in 1..=count {
        while !ready(&mut s, &mut live, &mut markets).await? {}
        finish(&mut s, &mut live, &mut markets).await?;
        assert_eq!(s.flow.primary.last_close, start + i * step);
        assert_eq!(s.flow.primary.last_close, live.last());
        assert_eq!(s.flow.primary.samples, i as u64);
        eprintln!(
            "verified public interval {i}, close lag {} ms",
            now_ms() - s.flow.primary.last_close * 1000
        );
    }
    Ok(())
}
