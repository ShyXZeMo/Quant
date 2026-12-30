//! Causal composition for high-resolution replay. Candle closes, reference
//! prices and conditional decisions have separate clocks. Saved cursors contain
//! numerical state only, never an executable or caller-supplied file path.
use super::{
    Cross, Fit, Frame, PriceModel, Ranking, Sampler, Status,
    book::{Admission, Books, Holding, Management, Point, Reference},
    price::{self, Ensemble, Prices},
    recovery::{self, Outcome, Recovery},
    release::{Distribution, Manager, Projection},
    screen::{Confirmation, Filter, Impulse, Screen, Screening, Watch},
};
use crate::{domain::Bar, strategy::Plan};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskModel {
    pub fit: Fit,
    pub threshold: f64,
    pub min_secs: u32,
}
impl RiskModel {
    pub fn validate(&self) -> Result<()> {
        self.fit.validate()?;
        ensure!(
            (0.0..=100.).contains(&self.threshold) && self.min_secs <= 2592000,
            "持仓恢复观察条件无效"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub screen: Screen,
    pub confirmation: Option<Confirmation>,
    pub price: Option<PriceModel>,
    pub recovery: Option<RiskModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub training_rules: Option<Vec<crate::strategy::program::Rule>>,
    pub reference: Reference,
    pub distribution: Distribution,
    pub sample_closes: bool,
    pub max_open_delay_secs: u32,
}
pub struct Pipeline<'a> {
    pub plan: &'a Plan,
    pub config: &'a Recipe,
    pub filter: Filter,
    training: Option<Filter>,
    pub management: Management,
    pub exits: Manager,
    pub step: i64,
}
impl Recipe {
    pub fn compile<'a>(
        &'a self,
        plan: &'a Plan,
        lot: f64,
        tick: f64,
        step: i64,
    ) -> Result<Pipeline<'a>> {
        let period = i64::from(plan.strategy.period_secs);
        ensure!(
            step > 0
                && 300 % step == 0
                && period % 300 == 0
                && period >= 300
                && self.max_open_delay_secs <= 3600,
            "参照模式的主周期须为 5 分钟的倍数，采样周期必须整除 5 分钟"
        );
        ensure!(
            self.sample_closes || plan.strategy.timing == crate::strategy::Timing::Intrabar,
            "收盘策略需要启用周期收盘采样"
        );
        match &self.price {
            Some(PriceModel::Rolling { calibration }) => calibration.validate()?,
            Some(PriceModel::Ensemble {
                delay_secs,
                calibration,
            }) => {
                ensure!((1..=86400).contains(delay_secs), "价格观测延迟无效");
                if let Some(window) = calibration {
                    window.validate()?;
                }
            }
            None => {}
        }
        if let Some(cfg) = &self.confirmation {
            cfg.validate()?;
        }
        if let Some(cfg) = &self.recovery {
            cfg.validate()?;
        }
        let training = if let Some(rules) = &self.training_rules {
            ensure!(
                self.recovery.is_some(),
                "独立样本规则需要先启用持仓恢复模型"
            );
            let mut screen = self.screen.clone();
            screen.rules = rules.clone();
            Some(screen.compile(&plan.strategy.symbol)?)
        } else {
            None
        };
        Sampler::new(plan)?;
        Ok(Pipeline {
            plan,
            config: self,
            filter: self.screen.compile(&plan.strategy.symbol)?,
            training,
            management: self.reference.compile(lot, tick, period)?,
            exits: self.distribution.compile(
                self.price.is_some(),
                self.recovery.is_some(),
                &self.screen,
            )?,
            step,
        })
    }
}

pub struct Sources<'a> {
    pub candles: &'a [[f64; 6]],
    pub signal_bars: &'a [Bar],
    pub preview: Option<Bar>,
    pub interest: &'a [crate::market::OpenInterest],
    pub cross: Option<Cross<'a>>,
    pub prices: Option<Prices<'a>>,
    pub ensembles: &'a [Ensemble],
    pub outcomes: &'a [Outcome],
}
impl Sources<'_> {
    fn score(
        &self,
        calibration: &mut price::Distribution,
        model: &PriceModel,
        at: i64,
        d: i8,
    ) -> Result<f64> {
        let PriceModel::Ensemble {
            delay_secs,
            calibration: window,
        } = model
        else {
            anyhow::bail!("需要价格组合");
        };
        let delay = *delay_secs;
        let v = self
            .prices
            .as_ref()
            .context("缺少价格评分行情")?
            .features(at, delay);
        ensure!(
            ["asset15_ret", "min3_ret"]
                .iter()
                .all(|id| v.get(*id).is_some_and(|x| x.is_finite())),
            "价格评分缺少当前可用的已收盘行情 {at}"
        );
        let model = price::active(self.ensembles, at)?;
        if let Some(w) = window {
            calibration.sample(w, model, at, d, &v)
        } else {
            model.score(at, d, &v)
        }
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Progress {
    pub samples: u64,
    pub signals: u64,
    pub selected: u64,
    pub deferred: u64,
    pub accepted: u64,
    pub scored: u64,
    pub direction: Status,
    pub basis: Status,
    pub recovery: Status,
    pub price: Status,
}

/// Optional observer for audit or low-memory export. Training never consumes
/// these outputs. Replaying an earlier cutoff cannot discover future fills.
pub trait Sink {
    fn decision(&mut self, p: Projection) -> Result<()>;
    /// Incremental consumers can observe a live reference before its final exit.
    /// The observer may copy an admission or a newly visible reduction only.
    fn changed(&mut self, _: &Projection) -> Result<()> {
        Ok(())
    }
    fn signal(&mut self, _: &Impulse) {}
    fn closed(&mut self, _: usize, _: &Holding) {}
    fn probability(&mut self, _: usize, _: &Holding, _: f64, _: f64) {}
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Track {
    quotes: recovery::Path,
}
/// A single independent walk-forward cohort. Outcomes become eligible only
/// after settlement. The same direction/basis observation can serve several
/// stages without using their trading results as the training target.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Training {
    lane: usize,
    decisions: Screening,
    pending: recovery::PendingOutcomes,
    settled: Vec<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other: Option<(usize, recovery::PendingOutcomes)>,
}
impl Training {
    fn records(&mut self, lane: usize) -> Option<&mut recovery::PendingOutcomes> {
        if self.lane == lane {
            return Some(&mut self.pending);
        }
        self.other
            .as_mut()
            .filter(|(n, _)| *n == lane)
            .map(|(_, p)| p)
    }
    fn finish(&mut self, lane: usize, h: &Holding) {
        if let Some(records) = self.records(lane) {
            let rows = std::mem::take(records).settle(-h.order.pulse.at, h.end, h.net);
            if rows.is_empty() {
                return;
            }
            let overlaps = self.settled.last().is_some_and(|o| o.at > rows[0].at);
            self.settled.extend(rows);
            // A short and long can finish in the opposite order to entry.
            if overlaps {
                self.settled.sort_by(|a, b| a.at.total_cmp(&b.at));
            }
        }
    }
    fn truncate(&mut self, policy: &RiskModel, at: i64) -> Result<()> {
        let (begin, _) = policy.fit.window.bounds(at)?;
        let i = self.settled.partition_point(|o| o.at < begin as f64);
        self.settled.drain(..i);
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Cursor {
    sampler: Sampler,
    filter: Screening,
    recovery: Recovery,
    labels: Training,
    ranking: Ranking,
    distribution: price::Distribution,
    slots: Vec<Books>,
    tracks: Vec<Track>,
    pending: Vec<(usize, Admission)>,
    watch: Option<Watch>,
    pub current: Option<Projection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short: Option<Projection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short_watch: Option<Watch>,
    pub last: i64,
    pub mark: f64,
    pub funding: f64,
    pub signal: i64,
    pub progress: Progress,
    last_frame: Frame,
    next: usize,
}
/// Ephemeral model-side exposure. The broker has a different journal and
/// may use an entirely different market. Never replay a past decision.
pub(crate) struct FundingSnapshot {
    slots: Vec<(usize, super::book::HeldAtCutoff)>,
    tails: [Option<f64>; 2],
}
impl Cursor {
    pub(crate) fn funding_snapshot(&self, p: &Pipeline, at: i64) -> Option<FundingSnapshot> {
        let slots: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, books)| {
                let held = books.at_cutoff(&p.management, at as f64);
                held.iter().any(Option::is_some).then_some((i, held))
            })
            .collect();
        let tails = [&self.current, &self.short].map(|a| {
            a.as_ref()
                .filter(|p| p.has_tail() && p.start < at as f64)
                .map(|p| p.start)
        });
        (!slots.is_empty() || tails.iter().any(Option::is_some))
            .then_some(FundingSnapshot { slots, tails })
    }
    pub(crate) fn settle_snapshot(&mut self, s: FundingSnapshot, delta: f64) {
        for (i, held) in s.slots {
            self.slots[i].settle_cutoff(held, delta);
        }
        for (p, old) in [&mut self.current, &mut self.short]
            .into_iter()
            .zip(s.tails)
        {
            if let Some(p) = p {
                p.adjust_tail_basis(old, delta);
            }
        }
        self.funding += delta;
    }
    /// Preserve only settled training evidence across a missing period.
    /// Rebuild indicators from independent candles. No open observation,
    /// unconfirmed order or partially observed label crosses the boundary.
    pub fn resume_after_gap(&mut self, p: &Pipeline) -> Result<()> {
        let mut next = Self::new(p)?;
        self.filter.discontinuity();
        self.ranking.discontinuity();
        next.filter = std::mem::take(&mut self.filter);
        next.ranking = std::mem::take(&mut self.ranking);
        next.distribution = std::mem::take(&mut self.distribution);
        next.labels.settled = std::mem::take(&mut self.labels.settled);
        next.recovery = std::mem::take(&mut self.recovery);
        next.progress = std::mem::take(&mut self.progress);
        *self = next;
        Ok(())
    }
    pub fn prime(
        &mut self,
        p: &Pipeline,
        source: &Sources,
        start: i64,
        out: &mut impl Sink,
    ) -> Result<()> {
        for row in source.candles.iter().take_while(|r| r[0] <= start as f64) {
            self.commit(p, *row, source.interest, out)?;
        }
        self.last = start;
        Ok(())
    }
    pub fn new(p: &Pipeline) -> Result<Self> {
        let lanes = 1 + p.config.confirmation.as_ref().map_or(0, |c| c.lanes);
        let lane = if p.training.is_some() { lanes } else { 0 };
        let lanes = lanes + usize::from(p.training.is_some());
        let dual = p.plan.strategy.hedge;
        let other =
            (dual && lane == 0 && p.config.recovery.is_some()).then(|| (lanes, Default::default()));
        let lanes = if dual { lanes * 2 } else { lanes };
        Ok(Self {
            ranking: Ranking::default(),
            distribution: price::Distribution::default(),
            labels: Training {
                lane,
                other,
                ..Default::default()
            },
            sampler: Sampler::new(p.plan)?,
            filter: Screening::default(),
            recovery: Recovery::default(),
            slots: vec![Books::default(); lanes],
            tracks: vec![Track::default(); lanes],
            pending: Vec::new(),
            watch: None,
            current: None,
            short: None,
            short_watch: None,
            last: 0,
            mark: 0.,
            funding: 0.,
            signal: 0,
            progress: Progress::default(),
            last_frame: Frame::default(),
            next: 0,
        })
    }
    pub fn references(&self) -> impl Iterator<Item = &Projection> {
        self.current.iter().chain(&self.short)
    }
    fn flush(&mut self, out: &mut impl Sink) -> Result<()> {
        for position in [&mut self.current, &mut self.short] {
            if position.as_ref().is_some_and(Projection::done) {
                out.decision(position.take().unwrap())?;
            } else if let Some(p) = position {
                out.changed(p)?;
            }
        }
        Ok(())
    }
    fn close(
        &mut self,
        p: &Pipeline,
        lane: usize,
        h: Holding,
        mid: f64,
        out: &mut impl Sink,
    ) -> Result<()> {
        if p.config.recovery.is_some() {
            self.labels.finish(lane, &h);
        }
        if lane != 0 && lane == self.labels.lane {
            return Ok(());
        }
        out.closed(lane, &h);
        if let Some(active) = self
            .current
            .iter_mut()
            .chain(&mut self.short)
            .find(|a| a.lane == lane)
            && active.start == h.start
            && !active.has_tail()
        {
            active.close(&p.exits, &p.management, &h, mid, self.funding);
        }
        self.flush(out)
    }
    pub fn fund(&mut self, p: &Pipeline, at: f64, cumulative: f64) {
        let inc = cumulative - self.funding;
        for b in &mut self.slots {
            b.fund(&p.management, at, inc);
        }
        self.funding = cumulative;
    }
    pub fn mark(&mut self, p: &Pipeline, t: f64, y: f64, out: &mut impl Sink) -> Result<()> {
        self.mark = y;
        for active in self.current.iter_mut().chain(&mut self.short) {
            active.mark(t, y);
        }
        for i in 0..self.slots.len() {
            if let Some(h) = self.slots[i].mark(&p.management, t, y) {
                self.close(p, i, h, y, out)?;
            }
        }
        self.flush(out)
    }
    pub fn commit(
        &mut self,
        p: &Pipeline,
        row: [f64; 6],
        interest: &[crate::market::OpenInterest],
        out: &mut impl Sink,
    ) -> Result<()> {
        let [ts, open, high, low, close, volume] = row;
        let b = Bar {
            ts: ts as i64,
            open,
            high,
            low,
            close,
            volume,
            mark: None,
            visible_at: None,
            liquidity_lots: None,
            funding_bps: None,
        };
        self.sampler.commit_with_interest(p.plan, b, 300, interest);
        if b.ts % p.management.period == 0
            && let Some(f) = self.sampler.frame()
            && f.ts == b.ts
        {
            self.last_frame = f;
            let point = Point {
                at: ts + 0.001,
                mid: f.close,
                last_signal: self.signal,
                frame: &f,
            };
            for i in 0..self.slots.len() {
                if let Some(h) = self.slots[i].update(&p.management, point, true)? {
                    self.close(p, i, h, close, out)?;
                }
            }
        }
        Ok(())
    }
    pub fn opening(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        row: [f64; 7],
        out: &mut impl Sink,
    ) -> Result<()> {
        let [end, _, first, price, high, low, volume] = row;
        if first == end {
            ensure!(volume == 0. && high == low, "空窗口含有交易");
            return Ok(());
        }
        self.admit(p, data, Some(end as i64), first, price, out)
    }
    /// A close-based decision still needs the next true opening. For an
    /// intrabar decision the next ordered print supplies that observation.
    fn admit(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        end: Option<i64>,
        first: f64,
        price: f64,
        out: &mut impl Sink,
    ) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }

        if p.plan.strategy.hedge && self.pending.len() > 1 {
            self.pending.sort_by_key(|(_, a)| a.pulse.at);
        }
        for (lane, mut a) in std::mem::take(&mut self.pending) {
            let observed = a.observed.unwrap_or(a.at as f64);
            if a.observed.is_none() {
                let Some(end) = end else {
                    self.pending.push((lane, a));
                    continue;
                };
                if end - a.at != p.step {
                    if lane != 0 && lane != self.labels.lane && end - a.pulse.at <= 86400 {
                        self.pending.push((lane, a));
                    }
                    continue;
                }
                if (first as i64) / p.step != a.at / p.step {
                    continue;
                }
            }
            if first < observed || first > observed + f64::from(p.config.max_open_delay_secs) {
                continue;
            }
            if lane == 0 {
                a.warning = p
                    .config
                    .confirmation
                    .as_ref()
                    .is_some_and(|c| c.warn(data.candles, a.at, &a.pulse));
            }
            // Confirmation lanes are logical IDs. Only the live references
            // need separate books. An explicit training cohort stays shared.
            let training = lane != 0 && lane == self.labels.lane;
            let short = p.plan.strategy.hedge && a.side < 0 && !training;
            let physical = if short {
                lane + self.slots.len() / 2
            } else {
                lane
            };
            if p.plan.strategy.hedge
                && lane != 0
                && !training
                && (if short { &self.short } else { &self.current }).is_some()
            {
                continue;
            }
            if !self.slots[physical].enter(&p.management, a, first, price, self.mark) {
                continue;
            }
            self.tracks[physical] = Track::default();
            if training {
                continue;
            }
            if lane == 0 {
                let active = if short {
                    &mut self.short
                } else {
                    &mut self.current
                };
                if let Some(active) = active {
                    active.finish(observed);
                }
                self.flush(out)?;
                let watch = if short {
                    &mut self.short_watch
                } else {
                    &mut self.watch
                };
                *watch = None;
                if let Some(model @ PriceModel::Ensemble { .. }) = &p.config.price {
                    a.score = data.score(&mut self.distribution, model, a.at, a.side)?;
                }
                if a.warning {
                    *watch = Some(Watch {
                        at: a.at,
                        quote: a.price,
                        pulse: a.pulse,
                        score: a.score,
                        reached: 0,
                        choice: 0,
                    });
                    self.progress.deferred += 1;
                    continue;
                }
            }
            let current = if short {
                &mut self.short
            } else {
                &mut self.current
            };
            ensure!(current.is_none(), "持仓参照的确认时钟发生重叠");
            let mut opened = self.slots[physical]
                .holding()
                .context("缺少持仓参照")?
                .clone();
            opened.order = a;
            *current = Projection::new(&opened, physical, &p.management, &p.exits)?;
            self.progress.accepted += u64::from(current.is_some());
            if let Some(active) = current {
                out.changed(active)?;
            }
        }
        Ok(())
    }

    pub fn quote(&mut self, p: &Pipeline, at: i64, price: f64, out: &mut impl Sink) -> Result<()> {
        self.quote_at(p, at as f64, price, out)
    }
    fn quote_at(&mut self, p: &Pipeline, t: f64, price: f64, out: &mut impl Sink) -> Result<()> {
        for active in self.current.iter_mut().chain(&mut self.short) {
            active.follow(&p.exits, &p.management, t, price, self.funding);
        }
        let f = self.last_frame;
        let point = Point {
            at: t,
            mid: price,
            last_signal: self.signal,
            frame: &f,
        };
        for i in 0..self.slots.len() {
            if let Some(h) = self.slots[i].update(&p.management, point, false)? {
                self.close(p, i, h, price, out)?;
            }
        }
        self.flush(out)
    }

    fn protect(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        b: Bar,
        forming: Option<f64>,
        out: &mut impl Sink,
    ) -> Result<()> {
        let t = forming.unwrap_or(b.ts as f64);
        let m = &p.management;
        for (i, slot) in self.slots.iter().enumerate() {
            let Some(h) = slot.holding().filter(|h| h.start < t) else {
                continue;
            };
            let mut probability = None;
            if forming.is_none()
                && let Some(cfg) = &p.config.recovery
            {
                if let Some(records) = self.labels.records(i) {
                    records.observe(h.net_at(m, t, m.fill(b.close, -h.side())));
                }
                let path = &mut self.tracks[i].quotes;
                let d = h.side();
                let movement = 100. * d * (b.close * (1. - d * m.half()) - h.entry) / h.entry;
                path.observe(t, movement, cfg.threshold);
                if b.ts == self.last_frame.ts
                    && t - h.start >= f64::from(cfg.min_secs)
                    && movement <= -cfg.threshold
                    && let Some(x) = path.features(&h.exposure(), &self.last_frame)
                {
                    if let Some(records) = self.labels.records(i) {
                        records.checkpoint(t + 0.001, x.clone());
                        if i != 0 && i == self.labels.lane {
                            continue;
                        }
                    }
                    self.recovery.update_with(
                        &cfg.fit,
                        data.outcomes,
                        &self.labels.settled,
                        b.ts,
                    )?;
                    probability = self.recovery.probability(&x);
                    if let Some(v) = probability {
                        out.probability(i, h, t + 0.001, v);
                        self.progress.scored += 1;
                    }
                }
            }
            if let Some(active) = self
                .current
                .iter_mut()
                .chain(&mut self.short)
                .find(|a| a.lane == i)
                && active.start == h.start
                && !active.has_tail()
            {
                active.on_quote(&p.exits, m, h, t, b.close, probability)?;
            }
        }
        self.flush(out)
    }

    /// One close on the signal clock. All adapters settle funding and mark
    /// observations before entering here. Training and execution see exactly
    /// the same quote, optional independent main candle and sample.
    pub fn sample(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        bar: Bar,
        first: f64,
        candle: Option<[f64; 6]>,
        out: &mut impl Sink,
    ) -> Result<()> {
        let empty = first == bar.ts as f64;
        if empty {
            ensure!(
                bar.volume == 0. && bar.high == bar.low && bar.ts > self.last,
                "无效的空采样"
            );
        } else {
            self.quote(p, bar.ts, bar.close, out)?;
        }
        if let Some(k) = candle {
            ensure!(k[0] == bar.ts as f64, "主周期收盘时间不一致");
            self.commit(p, k, data.interest, out)?;
        }
        if empty {
            self.last = bar.ts;
            self.progress.samples += 1;
            return Ok(());
        }
        self.advance(p, data, bar, first, out)
    }

    pub fn advance(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        b: Bar,
        first: f64,
        out: &mut impl Sink,
    ) -> Result<()> {
        let t = b.ts;
        ensure!(
            t > self.last && first <= t as f64 && first >= (t - p.step) as f64,
            "采样时间重复、乱序或越界"
        );
        let screen = &p.config.screen;
        self.filter.observe(screen, t, first, b.close, p.step)?;
        if let Some(PriceModel::Rolling { calibration }) = &p.config.price {
            self.ranking
                .observe(calibration, t, first, b.close, p.step)?;
        }
        self.protect(p, data, b, None, out)?;
        self.decide(p, data, b, None, out)?;
        self.last = t;
        self.progress.samples += 1;
        Ok(())
    }

    /// Ordered trades confirm pending admissions regardless of the signal
    /// cadence. Forming previews do not grow indicator or calibration history.
    pub(crate) fn print(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        at: f64,
        mut b: Bar,
        due: bool,
        out: &mut impl Sink,
    ) -> Result<()> {
        ensure!(
            (self.last as f64..(self.last + p.step) as f64).contains(&at)
                && b.close.is_finite()
                && b.close > 0.,
            "逐笔观察越过采样边界或价格无效"
        );
        self.admit(p, data, None, at, b.close, out)?;
        if !due {
            return Ok(());
        }
        b.ts = at as i64;
        b.mark = Some(self.mark);
        self.quote_at(p, at, b.close, out)?;
        self.protect(p, data, b, Some(at), out)?;
        self.decide(p, data, b, Some(at), out)
    }

    fn decide(
        &mut self,
        p: &Pipeline,
        data: &Sources,
        b: Bar,
        observed: Option<f64>,
        out: &mut impl Sink,
    ) -> Result<()> {
        let t = b.ts;
        let m = &p.management;
        let boundary = observed.is_none() && t % 300 == 0;
        let capital = m.policy.accounting.capital;
        let mut fresh = false;
        // Existing calibrated samples and their labels use seconds as
        // identity. Re-evaluate price and risk on every due print, but never
        // grant a second admission for an already emitted signal timestamp.
        // Signal OHLCV may come from a different venue or a synchronous
        // basket. Risk, the next executable quote and the fill path keep b.
        let input = if let Some(frame) = data.preview {
            ensure!(frame.ts == t, "独立信号采样时点不匹配");
            frame
        } else if !data.signal_bars.is_empty() {
            ensure!(observed.is_none(), "不得将历史收盘行情用于盘中信号");
            let n = data
                .signal_bars
                .binary_search_by_key(&t, |r| r.ts)
                .map_err(|_| anyhow::anyhow!("指定来源的收盘行情存在缺口"))?;
            data.signal_bars[n]
        } else {
            b
        };
        let raw = if observed.is_some() {
            (self.signal != t)
                .then(|| {
                    self.sampler
                        .signal(p.plan, input, capital, false, true, data.interest)
                })
                .flatten()
        } else if !boundary || (p.config.sample_closes && t % m.period == 0) {
            self.sampler
                .signal(p.plan, input, capital, boundary, false, data.interest)
        } else {
            None
        };
        if let Some(raw) = raw
            && let Some(frame) = self
                .sampler
                .frame()
                .filter(|f| f.ts <= t && t - f.ts < m.period && f.directional_atr() > 0.)
        {
            let pulse = Impulse {
                at: t,
                raw,
                side: raw,
                price: b.close,
                frame,
                rank: None,
                percentile: None,
            };
            let cross = data.cross.as_ref().and_then(|r| r.at(t));
            let signal = if observed.is_some() {
                let measured = self.filter.measure(&p.config.screen, pulse, cross, false)?;
                self.filter.route(&p.filter, measured, m.period, cross)?
            } else {
                self.filter.submit(&p.filter, pulse, m.period, cross)?
            };
            fresh = true;
            if let Some(filter) = &p.training {
                self.labels
                    .decisions
                    .route(filter, signal, m.period, cross)?;
            }
            self.signal = t;
            self.progress.signals += 1;
            out.signal(&signal);
        }
        for (_, retry) in &mut self.pending {
            if observed.is_some() || retry.observed.is_some() {
                continue;
            }
            retry.at = t;
            retry.price = b.close;
            retry.mark = self.mark;
        }
        for watch in [&mut self.watch, &mut self.short_watch] {
            if let Some(w) = watch
                && let Some(cfg) = &p.config.confirmation
                && let Some(side) = w.update(cfg, t, b.close, self.mark, fresh)
            {
                let a = Admission {
                    observed,
                    pulse: w.pulse,
                    side,
                    at: t,
                    price: b.close,
                    mark: self.mark,
                    warning: true,
                    score: w.score,
                };
                self.pending.push((1 + self.next % cfg.lanes, a));
                self.next += 1;
                *watch = None;
            }
        }
        if let Some(pulse) = self.filter.take(t, b.close) {
            let score = match &p.config.price {
                Some(PriceModel::Rolling { calibration }) => {
                    let rank = if observed.is_some() {
                        self.ranking
                            .preview(&self.last_frame, t, b.close, pulse.side)?
                    } else {
                        self.ranking.sample(
                            calibration,
                            &self.last_frame,
                            t,
                            b.close,
                            pulse.side,
                        )?
                    };
                    2. * rank - 1.
                }
                _ => 0.,
            };
            self.pending.push((
                0,
                Admission {
                    observed,
                    pulse,
                    side: pulse.side,
                    at: t,
                    price: b.close,
                    mark: self.mark,
                    warning: false,
                    score,
                },
            ));
            self.progress.selected += 1;
        }
        if p.training.is_some()
            && let Some(pulse) = self.labels.decisions.take(t, b.close)
        {
            self.pending.push((
                self.labels.lane,
                Admission {
                    observed,
                    pulse,
                    side: pulse.side,
                    at: t,
                    price: b.close,
                    mark: self.mark,
                    warning: false,
                    score: 0.,
                },
            ));
        }
        Ok(())
    }
    pub fn refresh(&mut self, p: &Pipeline, data: &Sources, at: i64) -> Result<()> {
        self.filter.refresh(&p.config.screen, at)?;
        if let Some(policy) = &p.config.recovery {
            self.labels.truncate(policy, at)?;
            self.recovery
                .update_with(&policy.fit, data.outcomes, &self.labels.settled, at)?;
        }
        match &p.config.price {
            Some(PriceModel::Rolling { calibration }) => {
                self.ranking.refresh(calibration, at)?;
                self.progress.price = self.ranking.status;
            }
            Some(PriceModel::Ensemble { calibration, .. }) => {
                let model = price::active(data.ensembles, at)?;
                self.progress.price = if let Some(w) = calibration {
                    self.distribution.refresh(w, model, at)?;
                    self.distribution.status
                } else {
                    model.status()
                };
            }
            None => {}
        }
        self.progress.direction = self.filter.direction.status;
        self.progress.basis = self.filter.basis.status;
        self.progress.recovery = self.recovery.status;
        Ok(())
    }
}
