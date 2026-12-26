//! Account-independent bridge from the incremental signal clock. The
//! shared checkpoint ends before activation. Thereafter each immutable
//! task advances its own cursor with observed opens and settled closes.
mod changes;

use super::super::{Compiled, compile, dataset::Bundle};
use super::{Head, Source, Stamp, State, archive, feed, home};
use crate::{
    domain::{Bar, decode},
    engine::layered::{
        Decisions,
        stream::{Edge, Flow},
    },
    jobs::Preparation,
    storage::Store,
    workbench::{calibrated, replay::Research},
};
use anyhow::{Context, Result, ensure};
use changes::Changes;
use serde_json::{Value, json};
use std::{collections::VecDeque, path::Path};

pub(super) fn capable(bundle: &Bundle, c: &Compiled) -> Result<()> {
    let i = &bundle.index;
    let spec = i
        .refresh
        .as_ref()
        .context("当前数据源没有实时行情配置，请选择支持增量行情的数据源")?;
    ensure!(
        i.venue == "gate" && i.interval == 10,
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
            spec.price_venue.as_deref() == Some("binance") && i.reference.is_some(),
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
        r.symbol == m.contract && r.exchange == m.venue && r.sample_seconds == m.interval,
        "实时信号要求 {} {}、{} 秒采样，请核对数据源与账户",
        m.venue,
        m.contract,
        m.interval
    );
    calibrated::overrides(&mut c.profile, &r.research_settings)?;
    c.profile.validate()?;
    Ok(c)
}

pub(crate) struct Live {
    source: Source,
    state: State,
    changes: Changes,
    prices: Option<feed::klines::Watch>,
}

pub(crate) struct Close {
    pub bar: Bar,
    pub first: f64,
    pub funding: Option<f64>,
    pub edges: Vec<Edge>,
}

impl Live {
    /// Lock only while reading the immutable checkpoint files. Neither a
    /// model refresh nor a second account can replace this task's cursor.
    fn load(mut source: Source, key: &str) -> Result<Self> {
        ensure!(
            archive::key(&source.program, &source.bundle)? == key,
            "数据源或模型版本已变化，请重新选择策略"
        );
        capable(&source.bundle, &source.program)?;
        let dir = source.cache.join(key);
        let base = base(&dir, &mut source)?;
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
            source,
            state,
            changes: Changes::default(),
            prices: None,
        })
    }
    pub async fn prepare(db: &Store, workspace: &str, run: &Research) -> Result<Self> {
        let program = program(run)?;
        let key = run.signal_version.clone().context("未绑定实时信号版本")?;
        let root = home::root(db, workspace)?;
        let signals = calibrated::root(db, workspace);
        tokio::task::spawn_blocking(move || {
            let bundle = Bundle::workspace(&root, &program)?;
            Self::load(
                Source {
                    program,
                    bundle,
                    signals,
                    cache: root.join("cache"),
                },
                &key,
            )
        })
        .await?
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
        if until == last && !self.state.market.five.is_empty() && self.changes.ready {
            return Ok(());
        }
        let from = if last == until { last - step } else { last };
        if self.prices.is_none()
            && matches!(
                source.program.recipe.price,
                Some(crate::learning::PriceModel::Ensemble { .. })
            )
        {
            self.prices = Some(feed::klines::Watch::new(&source.bundle.index)?);
        }
        if let Some(prices) = &self.prices {
            prices.advance(&mut self.state.market, until).await;
        }
        let batch = if until - from <= 300 {
            feed::settled(
                &source.bundle.index,
                &source.program,
                &mut self.state.market,
                from,
                until,
            )
            .await?
        } else {
            feed::gather(
                &source.bundle.index,
                &source.program,
                &mut self.state.market,
                from,
                until,
            )
            .await?
        };
        let state = &mut self.state;
        if !self.changes.ready || batch.start > last {
            source
                .bundle
                .models(&source.program, &mut state.market, batch.start)?;
        }
        if until > last {
            state.append(&source.program, batch)?;
        }
        ensure!(state.cursor.last == until, "预热没有到达最新收盘");
        self.changes = Changes::seed(
            &state.cursor,
            source.program.recipe.price.is_some(),
            state.recent.clone(),
        );
        Ok(())
    }
    pub async fn arm(&mut self, until: i64) -> Result<Flow> {
        self.warm(until).await?;
        let c = &self.source.program;
        let cfg = &c.profile.execution_modules;
        let step = i64::from(cfg.context.interval);
        let rows = feed::prior(
            &self.source.bundle.index,
            until,
            step,
            i64::from(cfg.allocation.lookback_secs),
        )
        .await?;
        let prior: VecDeque<_> = rows.into_iter().map(|b| [b.ts as f64, b.close]).collect();
        Flow::new(&Decisions::new(cfg)?, until, self.state.cursor.mark, prior)
    }
    /// Compile once per active graph. The cursor and rolling lookbacks
    /// remain mutable, the plan and model parameters are borrowed read-only.
    pub fn clock(&mut self) -> Result<Clock<'_>> {
        let c = &self.source.program;
        let m = &c.profile.execution_modules.context;
        ensure!(self.changes.ready, "实时信号尚未预热");
        Ok(Clock {
            source: &self.source,
            state: &mut self.state,
            changes: &mut self.changes,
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
    state: &'a mut State,
    changes: &'a mut Changes,
    prices: Option<&'a feed::klines::Watch>,
    pipeline: crate::learning::runner::Pipeline<'a>,
    first: Option<(f64, f64)>,
}
impl Clock<'_> {
    pub fn last(&self) -> i64 {
        self.state.cursor.last
    }
    pub fn evidence(&self) -> Value {
        let cur = &self.state.cursor;
        json!({"source":"projection","as_of":cur.last,"progress":cur.progress,
            "recent":self.changes.recent,"gaps":self.state.gaps,
            "reference":cur.current.as_ref().map(|p|json!({"id":p.order.pulse.at,"at":p.start,"side":p.order.side,"stop":p.stop}))})
    }

    pub fn mark(&mut self, at: f64, price: f64) -> Result<Vec<Edge>> {
        ensure!(
            at >= self.last() as f64
                && at < (self.last() + self.pipeline.step) as f64
                && price.is_finite()
                && price > 0.,
            "盘中标记价越过采样边界"
        );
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

        self.state.cursor.opening(
            &self.pipeline,
            &self.state.market.sources(),
            [(start + step) as f64, price, at, price, price, price, 0.],
            self.changes,
        )?;
        self.first = Some((at, price));
        Ok(self.changes.take())
    }
    pub fn opened(&self) -> bool {
        self.first.is_some()
    }
    pub async fn close(&mut self) -> Result<Close> {
        let start = self.last();
        let c = &self.source.program;
        let cfg = &c.profile.execution_modules.context;
        let step = i64::from(cfg.interval);
        let end = start + step;
        let (first, open) = self.first.context("采样期间没有收到真实首笔成交")?;
        if let Some(prices) = self.prices {
            prices.advance(&mut self.state.market, end).await;
        }
        let batch = feed::settled(
            &self.source.bundle.index,
            c,
            &mut self.state.market,
            start,
            end,
        )
        .await?;
        ensure!(
            batch.start == start && batch.bars.len() == 1 && batch.marks.len() == 2,
            "实时采样不允许跳过行情缺口"
        );
        let mut bar = batch.bars[0];
        let mark = batch.marks[1];
        ensure!(
            bar.ts == end && mark.ts == end && (bar.open - open).abs() < cfg.tick_size * 0.5,
            "逐笔首价与已发布开盘价不一致，不能继续推断信号"
        );

        let src = self.state.market.sources();
        let cursor = &mut self.state.cursor;
        let mut funding = None;
        for (at, rate) in batch.funding {
            ensure!(
                at == end && funding.is_none(),
                "资金费结算时点与标记价格未对齐"
            );
            let value = cursor.funding + rate * mark.close;
            funding = Some(value - cursor.funding);
            cursor.fund(&self.pipeline, at as f64, value);
        }
        let sink = &mut *self.changes;
        cursor.mark(&self.pipeline, end as f64, mark.close, sink)?;
        bar.mark = Some(mark.close);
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
            funding,
            edges: sink.take(),
        })
    }
}

/// Reading a ready calibration never loads a completed signal list or
/// re-publishes historical reports. First use builds the shared checkpoint.
fn base(dir: &Path, source: &mut Source) -> Result<Stamp> {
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
        &source.signals,
        &Preparation::default(),
    )
}

#[cfg(test)]
mod tests;
