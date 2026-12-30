//! Account-independent bridge from the incremental signal clock. The
//! shared checkpoint ends before activation. Thereafter each immutable
//! task advances its own cursor with observed opens and settled closes.
mod changes;
pub(super) mod financing;

use super::super::{
    Compiled, compile,
    dataset::{Bundle, Index},
};
use super::{Head, Source, Stamp, State, archive, feed, home};
use crate::{
    domain::{Bar, Instrument, decode},
    engine::layered::stream::Edge,
    jobs::Preparation,
    storage::Store,
    workbench::{calibrated, replay::Research, ticks::Window},
};
use anyhow::{Context, Result, ensure};
use changes::Changes;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn capable(bundle: &Bundle, c: &Compiled) -> Result<()> {
    let i = &bundle.index;
    let spec = i
        .refresh
        .as_ref()
        .context("当前数据源没有实时行情配置，请选择支持增量行情的数据源")?;
    ensure!(
        feed::capable(&i.venue, i.interval),
        "当前数据源还没有对应的实时采样器"
    );
    ensure!(
        [spec.trade_volume, spec.source_volume]
            .into_iter()
            .all(|n| n.is_finite() && n > 0.),
        "成交量换算无效"
    );
    if matches!(
        c.recipe.price,
        Some(crate::learning::PriceModel::Ensemble { .. })
    ) {
        ensure!(
            spec.price_venue
                .as_deref()
                .is_some_and(|v| feed::capable(v, 300))
                && i.reference.is_some(),
            "组合定价缺少实时参照行情"
        );
    }
    Ok(())
}

pub(crate) fn bind(db: &Store, workspace: &str, r: &mut Research) -> Result<()> {
    let c = compile(&r.profile)?;
    let bundle = Bundle::workspace(&home::root(db, workspace)?, &c)?;
    capable(&bundle, &c)?;
    r.signal_version = Some(archive::key(&c, &bundle)?);
    r.exchange = bundle.index.venue;
    program(r)?;
    Ok(())
}

pub(crate) fn program(r: &Research) -> Result<Compiled> {
    let mut c = compile(&r.profile)?;
    let m = &c.profile.execution_modules.context;
    ensure!(
        r.source == "public" && r.signal_version.is_some() && r.revision.is_some(),
        "请从已保存的策略使用实时公开行情启动，历史指令无法交易"
    );
    ensure!(
        r.symbol == m.contract
            && feed::capable(&r.exchange, r.sample_seconds)
            && feed::capable(r.signal_exchange(), r.sample_seconds),
        "请核对实时合约 {}、行情平台和采样周期",
        m.contract
    );
    let runtime = r.execution_clock(&c.plan.strategy);
    ensure!(
        r.sample_seconds < 300 || c.recipe.sample_closes || runtime.evaluation.intrabar(),
        "当前方案只取盘中信号，5 分钟采样时请选择盘中评估"
    );
    c.recipe.compile(
        &c.plan,
        m.lot_size,
        m.tick_size,
        i64::from(r.sample_seconds),
    )?;
    c.select_inputs(r)?;
    calibrated::overrides(&mut c.profile, &r.research_settings)?;
    c.profile.validate()?;
    Ok(c)
}

pub(crate) struct Live {
    market: Index,
    reset: bool,
    source: Source,
    state: State,
    changes: Changes,
    prices: Option<feed::klines::Watch>,
    financing: financing::Financing,
}

pub(crate) struct Close {
    pub bar: Bar,
    pub first: f64,
    pub edges: Vec<Edge>,
}

impl Live {
    /// Lock only while reading the immutable checkpoint files. Neither a
    /// model refresh nor a second account can replace this task's cursor.
    fn load(mut source: Source, key: &str, signals: &Path) -> Result<Self> {
        ensure!(
            archive::key(&source.program, &source.bundle)? == key,
            "数据源或模型版本已变化，请重新选择策略"
        );
        capable(&source.bundle, &source.program)?;
        let dir = source.cache.join(key);
        let base = base(&dir, &mut source, signals)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("update.lock"))?;
        fs2::FileExt::lock_shared(&lock)?;
        let head = Head::read(&dir, key)?;
        let state = State::load(&dir, &base, head.as_ref())?;
        Ok(Self {
            market: source.bundle.index.clone(),
            reset: false,
            source,
            state,
            changes: Changes::default(),
            prices: None,
            financing: Default::default(),
        })
    }
    pub async fn prepare(db: &Store, workspace: &str, run: &Research) -> Result<Self> {
        let program = program(run)?;
        let key = run.signal_version.clone().context("未绑定实时信号版本")?;
        let step = run.sample_seconds;
        let root = home::root(db, workspace)?;
        let signals = calibrated::root(db, workspace);
        tokio::task::spawn_blocking(move || {
            let bundle = Bundle::workspace(&root, &program)?;
            let mut live = Self::load(
                Source {
                    program,
                    bundle,
                    cache: root.join("cache"),
                },
                &key,
                &signals,
            )?;
            live.retime(step)?;
            Ok(live)
        })
        .await?
    }
    /// An interval override never changes the signed calibration or its cache.
    /// Fast samples are built fresh from the account's ordered stream.
    pub(in crate::workbench) fn retime(&mut self, step: u32) -> Result<()> {
        ensure!(
            !self.changes.ready && feed::capable(&self.market.venue, step),
            "实时采样周期无效"
        );
        if self.market.interval != step {
            self.market.interval = step;
            self.source
                .program
                .profile
                .execution_modules
                .context
                .interval = step;
            self.reset = true;
            self.state.market = Default::default();
        }
        Ok(())
    }
    /// Keep the training index, signed-off recipe and account contract
    /// distinct. Only this task's compiled copy sees venue-specific units.
    pub fn bind_markets(
        &mut self,
        signal: &Instrument,
        execution: &Instrument,
        mode: crate::workbench::replay::SignalSource,
    ) -> Result<crate::strategy::layers::Policy> {
        ensure!(!self.changes.ready, "不能在运行中替换行情");
        // The shared model checkpoint has the original venue's indicator
        // history. A private selection must prime a new rolling window.
        if self.source.program.inputs.is_some() {
            self.reset = true;
            self.state.market = Default::default();
        }
        let policy = &mut self.source.program.profile.execution_modules;
        for market in [signal, execution] {
            market.validate()?;
            ensure!(
                market.symbol == self.market.symbol
                    && feed::capable(&market.exchange, self.market.interval),
                "实时合约或采样不受支持"
            );
        }
        if signal.exchange != self.market.venue
            || !feed::native(&signal.exchange, self.market.interval)
        {
            self.state.market = Default::default();
        }
        if signal.exchange != self.market.venue {
            self.market.venue.clone_from(&signal.exchange);
            let spec = self.market.refresh.as_mut().context("缺少实时采样配置")?;
            spec.trade_volume = signal.contract_size;
            spec.source_volume = signal.contract_size;
        }
        if mode != crate::workbench::replay::SignalSource::Strategy
            && let Some(spec) = self.market.refresh.as_mut()
            && spec.price_venue.is_some()
            && spec.price_venue.as_deref() != Some(signal.exchange.as_str())
        {
            // All live auxiliary quotes now come from the account market.
            // The original recipe's reference venue is available explicitly.
            spec.price_venue = Some(signal.exchange.clone());
            let m = &mut self.state.market;
            m.asset.clear();
            m.relative.clear();
            m.quoted.clear();
            m.minute.clear();
        }
        let assign = |cfg: &mut crate::strategy::layers::Market, inst: &Instrument| {
            cfg.venue.clone_from(&inst.exchange);
            cfg.tick_size = inst.tick_size;
            cfg.lot_size = inst.units();
        };
        // If the contract grid changed, reference books must be reconstructed
        // with the new units as well. Never reuse an old quantity as new lots.
        if (policy.context.lot_size - signal.units()).abs() > signal.units() * 1e-8
            || (policy.context.tick_size - signal.tick_size).abs() > signal.tick_size * 1e-8
        {
            self.state.market = Default::default();
            self.reset = true;
        }
        assign(&mut policy.context, signal);
        let mut execution_policy = policy.clone();
        assign(&mut execution_policy.context, execution);
        // Configuration and preflight are synchronous and side-effect free.
        // Open public subscriptions only in the asynchronous warm-up.
        self.financing.market = Some(signal.clone());
        Ok(execution_policy)
    }
    pub fn program(&self) -> &Compiled {
        &self.source.program
    }
    pub fn last(&self) -> i64 {
        self.state.cursor.last
    }
    /// The checkpoint may be a historical base or a later monthly/intraday
    /// refresh. Replay the remaining public samples without a broker attached.
    pub async fn warm(&mut self, until: i64) -> Result<()> {
        let last = self.last();
        let source = &self.source;
        let m = &source.program.profile.execution_modules.context;
        let step = i64::from(m.interval);
        ensure!(
            until >= last && until % step == 0,
            "实时数据源位于未来或采样边界无效"
        );
        if let Some(market) = self.financing.market.take() {
            self.financing.feed = Some(crate::workbench::funding::start(&market));
        }
        if until == last && !self.state.market.five.is_empty() && self.changes.ready {
            return Ok(());
        }
        let from = if last == until { last - step } else { last };
        if self.prices.is_none()
            && self
                .market
                .refresh
                .as_ref()
                .and_then(|s| s.price_venue.as_deref())
                == Some("binance")
            && matches!(
                source.program.recipe.price,
                Some(crate::learning::PriceModel::Ensemble { .. })
            )
        {
            self.prices = Some(feed::klines::Watch::new(&self.market)?);
        }
        if let Some(prices) = &self.prices {
            prices.advance(&mut self.state.market, until).await;
        }
        if self.reset
            || self.market.venue != source.bundle.index.venue
            || !feed::native(&self.market.venue, self.market.interval)
        {
            let st = &mut self.state;
            let c = &source.program;
            let begin = if self.changes.ready { last } else { until };
            feed::Candles::Native
                .auxiliary(&self.market, c, &mut st.market, begin, until, true)
                .await?;
            if !self.changes.ready {
                source.bundle.models(c, &mut st.market, until)?;
                if until > last {
                    st.gaps.push([last, until]);
                }
            }
            let p = c.recipe.compile(&c.plan, m.lot_size, m.tick_size, step)?;
            st.recent = Default::default();
            st.cursor.resume_after_gap(&p)?;
            st.cursor
                .prime(&p, &st.market.sources(), until, &mut st.recent)?;
            st.cursor.refresh(&p, &st.market.sources(), until)?;
            self.changes = Changes::seed(&st.cursor, c.recipe.price.is_some(), st.recent.clone());
            return Ok(());
        }
        let batch = {
            let prices = async {
                if until - from <= 300 {
                    feed::settled(
                        &self.market,
                        &source.program,
                        &mut self.state.market,
                        from,
                        until,
                        None,
                    )
                    .await
                } else {
                    feed::prices(
                        &self.market,
                        &source.program,
                        &mut self.state.market,
                        from,
                        until,
                    )
                    .await
                }
            };

            // During pre-activation only, reuse realized history if it arrives
            // while the candles load. A slow rate request never delays a start.
            let inst = self.financing.feed.as_ref().map(|v| v.instrument.clone());
            let history = async {
                if let Some(i) = inst {
                    crate::workbench::funding::recent(&i, from, until)
                        .await
                        .unwrap_or_default()
                } else {
                    Default::default()
                }
            };
            tokio::pin!(prices);
            tokio::select! {
                biased;
                rows=history=>{ self.financing.warm=rows; prices.await? }
                batch=&mut prices=>batch?,
            }
        };
        let state = &mut self.state;
        if !self.changes.ready || batch.start > last {
            source
                .bundle
                .models(&source.program, &mut state.market, batch.start)?;
        }
        if until > last {
            state.append_with(&source.program, batch, Some(&mut self.financing))?;
        }
        self.financing.warm.clear();
        ensure!(state.cursor.last == until, "预热没有到达最新收盘");
        self.changes = Changes::seed(
            &state.cursor,
            source.program.recipe.price.is_some(),
            state.recent.clone(),
        );
        Ok(())
    }
    pub async fn arm(&mut self, until: i64, mark: f64) -> Result<f64> {
        self.warm(until).await?;
        if self.reset
            || self.market.venue != self.source.bundle.index.venue
            || !feed::native(&self.market.venue, self.market.interval)
        {
            ensure!(mark.is_finite() && mark > 0., "启动时缺少标记价格");
            self.state.cursor.mark = mark;
        }
        Ok(self.state.cursor.mark)
    }
    /// Compile once per active graph. The cursor and rolling lookbacks
    /// remain mutable, the plan and model parameters are borrowed read-only.
    pub fn clock(&mut self) -> Result<Clock<'_>> {
        let c = &self.source.program;
        let m = &c.profile.execution_modules.context;
        ensure!(self.changes.ready, "实时信号尚未预热");
        Ok(Clock {
            source: &self.source,
            market: &self.market,
            state: &mut self.state,
            changes: &mut self.changes,
            financing: &mut self.financing,
            prices: self.prices.as_ref(),
            pipeline: c
                .recipe
                .compile(&c.plan, m.lot_size, m.tick_size, i64::from(m.interval))?,
            first: None,
        })
    }
}
pub(crate) struct Clock<'a> {
    source: &'a Source,
    market: &'a Index,
    state: &'a mut State,
    changes: &'a mut Changes,
    financing: &'a mut financing::Financing,
    prices: Option<&'a feed::klines::Watch>,
    pipeline: crate::learning::runner::Pipeline<'a>,
    first: Option<(f64, f64)>,
}
impl Clock<'_> {
    pub fn signal_bar(&mut self, bar: Option<Bar>) {
        self.state.market.preview = bar;
    }
    pub fn last(&self) -> i64 {
        self.state.cursor.last
    }
    pub fn evidence(&self) -> Value {
        let cur = &self.state.cursor;
        json!({"source":"projection","signal_funding_pending":self.financing.count(),"as_of":cur.last,"progress":cur.progress,
            "recent":self.changes.recent,"gaps":self.state.gaps,"signal_exchange":self.market.venue,
            "references":cur.references().map(|p|json!({"id":p.order.pulse.at,"at":p.start,"side":p.order.side,"stop":p.stop})).collect::<Vec<_>>(),
            "reference":cur.current.as_ref().map(|p|json!({"id":p.order.pulse.at,"at":p.start,"side":p.order.side,"stop":p.stop}))})
    }

    pub fn mark(&mut self, at: f64, price: f64) -> Result<Vec<Edge>> {
        let start = self.last();
        let end = start + self.pipeline.step;
        ensure!(
            (start as f64..end as f64).contains(&at),
            "盘中标记价越过采样边界，时间 {at:.3}，应在 [{start}, {end}) 内"
        );
        ensure!(price.is_finite() && price > 0., "盘中标记价格无效");
        self.financing
            .apply(&mut self.state.cursor, at.floor() as i64);
        self.state
            .cursor
            .mark(&self.pipeline, at, price, self.changes)?;
        Ok(self.changes.take())
    }
    /// Process exactly the first real trade. Never take the interval's high,
    /// low or close as an input when confirming its opening decision.
    pub fn opening(&mut self, at: f64, price: f64) -> Result<Vec<Edge>> {
        let c = &self.source.program;
        let cfg = &c.profile.execution_modules.context;
        let step = i64::from(cfg.interval);
        let start = self.last();
        ensure!(
            self.changes.ready
                && self.first.is_none()
                && at >= start as f64
                && at < (start + step) as f64
                && price.is_finite()
                && price > 0.,
            "首笔成交过期或不属于当前采样"
        );

        self.financing
            .apply(&mut self.state.cursor, at.floor() as i64);
        self.state.cursor.opening(
            &self.pipeline,
            &self.state.market.sources(),
            [(start + step) as f64, price, at, price, price, price, 0.],
            self.changes,
        )?;
        self.first = Some((at, price));
        Ok(self.changes.take())
    }
    pub fn print(&mut self, at: f64, bar: Bar, due: bool) -> Result<Vec<Edge>> {
        ensure!(self.opened(), "首笔交易尚未确认");
        self.financing
            .apply(&mut self.state.cursor, at.floor() as i64);
        self.state.cursor.print(
            &self.pipeline,
            &self.state.market.sources(),
            at,
            bar,
            due,
            self.changes,
        )?;
        Ok(self.changes.take())
    }
    pub fn opened(&self) -> bool {
        self.first.is_some()
    }
    pub(in crate::workbench) async fn close(
        &mut self,
        observed: Window,
        held: bool,
        rec: &mut crate::workbench::recovery::Recovery,
        check: Option<&crate::workbench::dispatch::Protection<'_>>,
    ) -> Result<Close> {
        let start = self.last();
        let c = &self.source.program;
        let cfg = &c.profile.execution_modules.context;
        let step = i64::from(cfg.interval);
        let end = start + step;
        let empty = observed.bar.volume == 0. && observed.first == end as f64;
        let (first, open) = if empty {
            ensure!(self.first.is_none(), "空窗口含有首价");
            (observed.first, observed.bar.open)
        } else {
            self.first.context("采样期间没有收到真实首笔成交")?
        };
        if let Some(prices) = self.prices {
            prices.advance(&mut self.state.market, end).await;
        }
        let native = feed::native(&self.market.venue, self.market.interval);
        let batch = loop {
            if let Some(batch) = rec
                .attempt(
                    "收盘和辅助行情",
                    end * 1000,
                    check,
                    Box::pin(feed::settled(
                        self.market,
                        c,
                        &mut self.state.market,
                        start,
                        end,
                        Some(observed),
                    )),
                )
                .await?
            {
                break batch;
            }
        };
        ensure!(
            batch.start == start && batch.bars.len() == 1,
            "实时采样不允许跳过行情缺口"
        );
        let mut bar = batch.bars[0];
        let mark = if native {
            ensure!(
                batch.marks.len() == 2 && batch.marks[1].ts == end,
                "标记价格未落在采样末尾"
            );
            batch.marks[1].close
        } else {
            bar.mark.context("逐笔窗口缺少标记价格")?
        };
        ensure!(
            bar.ts == end
                && observed.first == first
                && (bar.open - open).abs() < cfg.tick_size * 0.5,
            "信号与逐笔窗口的首笔成交不一致"
        );
        let src = self.state.market.sources();
        let cursor = &mut self.state.cursor;
        let sink = &mut *self.changes;
        if !held {
            self.financing.observe(cursor, &self.pipeline, end, mark);
            cursor.mark(&self.pipeline, end as f64, mark, sink)?;
        }
        bar.mark = Some(mark);
        let candle = if end % 300 == 0 {
            Some(*src.candles.last().context("主周期尚未收盘")?)
        } else {
            None
        };
        cursor.sample(&self.pipeline, &src, bar, first, candle, sink)?;
        if end % 300 == 0 {
            cursor.refresh(&self.pipeline, &src, end)?;
        }
        feed::retain(&mut self.state.market, end);
        self.first = None;
        Ok(Close {
            bar,
            first,
            edges: sink.take(),
        })
    }
}

/// Reading a ready calibration never loads a completed signal list or
/// re-publishes historical reports. First use builds the shared checkpoint.
fn base(dir: &Path, source: &mut Source, signals: &Path) -> Result<Stamp> {
    if dir.try_exists()? {
        let stamp: Stamp = decode(&home::read(&dir.join("status.json"), 65536)?)?;
        ensure!(
            stamp.source.until == source.bundle.index.until
                && stamp.source.start == source.bundle.index.start
                && stamp.source.inputs
                    == source.program.profile.execution_modules.calibrated.inputs,
            "信号断点与当前配置不匹配"
        );
        return Ok(stamp);
    }
    archive::build(
        &source.bundle,
        &mut source.program,
        &source.cache,
        signals,
        &Preparation::default(),
    )
}

#[cfg(test)]
mod tests;
