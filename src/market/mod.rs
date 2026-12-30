//! Input contract, visibility ordering and aggregation. No exchange access in replay.
pub mod archive;
pub mod collector;
mod events;
mod frames;
pub(crate) mod funding;
pub mod policy;
mod references;
mod signals;
pub mod sources;
pub(crate) use references::Publications;
pub use signals::SignalTape;

use crate::{
    domain::{Bar, valid_name},
    strategy::Plan,
};
use anyhow::{Result, ensure};
pub use events::{Event, EventCursor};
pub use frames::Market;
use serde::{Deserialize, Serialize};

/// Public feeds use base-asset quantity, never quote notional or lots.
/// Both clocks are UTC seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenInterest {
    pub ts: i64,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_at: Option<i64>,
}

impl OpenInterest {
    pub fn visible(self) -> i64 {
        self.visible_at.unwrap_or(self.ts)
    }
    pub fn validate(rows: &[Self]) -> Result<()> {
        let mut last = None;
        for &row in rows {
            ensure!(
                (0..=253402300799).contains(&row.ts)
                    && row.ts % 300 == 0
                    && (row.ts..=253402300799).contains(&row.visible())
                    && (0.0..=1e20).contains(&row.value)
                    && last.is_none_or(|p: Self| p.ts < row.ts && p.visible() <= row.visible()),
                "持仓量无效、重复、时间错位或可见时间逆序 {}",
                row.ts
            );
            last = Some(row);
        }
        Ok(())
    }
    /// A rolling execution context only needs the maximum OI_AT delay plus
    /// one boundary. Historical snapshots keep their complete immutable tape.
    pub(crate) fn trim(rows: &mut Vec<Self>) {
        if let Some(last) = rows.last() {
            let cutoff = last.ts - 86400;
            let n = rows.partition_point(|row| row.ts < cutoff);
            rows.drain(..n);
            if rows.capacity() > 2048 {
                rows.shrink_to_fit()
            }
        }
    }
    pub(crate) fn append(rows: &mut Vec<Self>, part: Vec<Self>) -> Result<()> {
        if part.is_empty() {
            return Ok(());
        }
        Self::validate(&part)?;
        if let Some(previous) = rows.last() {
            ensure!(
                part[0].ts > previous.ts && part[0].visible() >= previous.visible(),
                "持仓量续算时间重复或逆序"
            );
        }
        Self::trim(rows);
        rows.extend(part);
        Ok(())
    }
    pub fn at(rows: &[Self], ts: i64, as_of: i64) -> Option<f64> {
        let point = rows.get(rows.binary_search_by_key(&ts, |s| s.ts).ok()?)?;
        (point.visible() <= as_of).then_some(point.value)
    }
}

/// A reference perpetual close at the same 5-minute boundary. On the hour,
/// include both spot closes in traded-symbol, reference-symbol order.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossClose {
    pub ts: i64,
    pub reference: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    /// Immutable strategy input policy. Execution and settlement stay with the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_sources: Option<sources::DataSources>,
    /// Independent, synchronized signal tape, only for configured OHLC/volume.
    #[serde(default, skip_serializing_if = "SignalTape::is_empty")]
    pub signal_bars: SignalTape,
    /// Extra public markets frozen with the observed prefix. The signal
    /// instrument supplies the primary venue, including on a cross-venue run.
    #[serde(
        default,
        skip_serializing_if = "crate::exchange::venue::MarketGroup::is_empty"
    )]
    pub aggregate_exchanges: crate::exchange::venue::MarketGroup,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_interest: Vec<OpenInterest>,
    /// Server-bound historical clock. Standard candle jobs predate this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordered: Option<policy::Ordered>,
    /// Provenance of public research candles, including 5m warm-up and reference contracts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replacements: Vec<archive::Replacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross: Vec<CrossClose>,
    pub version: String,
    pub interval_secs: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bars: Vec<Bar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Event>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub references: std::collections::BTreeMap<String, Vec<Bar>>,
    /// Server-assigned immutable digest. Never a path provided by a browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    /// Bars prior to the requested window warm the indicators only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_from: Option<i64>,
    /// Closed 5-minute history for indicator warm-up only. It must join the
    /// native tape exactly. This avoids fabricating intrabar prices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warmup_5m: Vec<Bar>,
}

impl Dataset {
    pub(crate) fn signal(&self, bar: Bar) -> Result<Bar> {
        if !self
            .data_sources
            .as_ref()
            .is_some_and(sources::DataSources::custom_bars)
        {
            return Ok(bar);
        }
        let i = self
            .signal_bars
            .rows()
            .binary_search_by_key(&bar.ts, |v| v.ts)
            .map_err(|_| anyhow::anyhow!("指定信号行情缺少 {} 的收盘数据", bar.ts))?;
        let mut signal = self.signal_bars.rows()[i];
        ensure!(
            signal.visible() <= bar.visible(),
            "该信号行情在当前时刻尚不可见"
        );
        signal.visible_at = bar.visible_at;
        Ok(signal)
    }
    pub(crate) fn verify_boundary(&self, first: i64) -> Result<()> {
        if let Some(tail) = self.warmup_5m.last() {
            ensure!(
                tail.ts + i64::from(self.interval_secs) == first,
                "预热数据与采样行情有缺口或重叠"
            );
        }
        Ok(())
    }
    pub fn validate(&self, plan: &Plan) -> Result<()> {
        ensure!(valid_name(&self.version), "数据版本必填");
        plan.validate_interval(self.interval_secs)?;
        ensure!(
            !plan.library.uses_open_interest() || !self.open_interest.is_empty(),
            "策略使用持仓量，离线回放缺少 data.open_interest。工作台可从所选交易所的公开行情获取"
        );
        OpenInterest::validate(&self.open_interest)?;
        if let Some(s) = &self.data_sources {
            s.validate()?;
            ensure!(
                self.aggregate_exchanges.is_empty(),
                "数据快照同时含有新旧数据源"
            );
        }
        self.signal_bars.validate()?;
        if self
            .data_sources
            .as_ref()
            .is_some_and(sources::DataSources::custom_bars)
        {
            ensure!(
                !self.signal_bars.is_empty()
                    && self.ordered.is_none()
                    && plan.strategy.calibrated.is_none(),
                "独立价格或成交量需要对应的信号收盘行情"
            );
        }
        if !self.signal_bars.is_empty() {
            ensure!(
                self.data_sources
                    .as_ref()
                    .is_some_and(sources::DataSources::custom_bars),
                "独立信号行情缺少来源"
            );
            let mut prior = None;
            for &bar in self.signal_bars.rows() {
                validate_next(prior, bar, self.interval_secs)?;
                prior = Some(bar);
            }
        }
        if let Some(clock) = &self.ordered {
            ensure!(
                self.archive.is_some()
                    && self.trade_from.is_some_and(|t| t < clock.until)
                    && clock.until <= 8_000_000_000
                    && clock.until % i64::from(self.interval_secs) == 0
                    && policy::SAMPLES.contains(&self.interval_secs)
                    && plan.strategy.calibrated.is_none(),
                "逐笔回放需要已核验的本地行情、起止和采样周期"
            );
        }
        if let Some(start) = self.trade_from {
            ensure!(
                (0..=253402300799).contains(&start) && start % i64::from(self.interval_secs) == 0,
                "交易起点须与采样间隔对齐"
            );
        }
        if let Some(tail) = self.warmup_5m.last() {
            ensure!(
                self.warmup_5m.len() <= 10000
                    && self.interval_secs < 300
                    && plan.strategy.period_secs.is_multiple_of(300)
                    && plan.periods.iter().all(|p| p.is_multiple_of(300))
                    && plan.strategy.references.is_empty()
                    && plan.strategy.events.is_none()
                    && self.trade_from.is_some_and(|t| t >= tail.ts),
                "预热历史与策略周期不兼容"
            );
            let mut previous = None;
            for &bar in &self.warmup_5m {
                validate_next(previous, bar, 300)?;
                ensure!(bar.visible() == bar.ts, "预热数据含有延迟可见的价格");
                previous = Some(bar);
            }
            if let Some(first) = self.bars.first() {
                self.verify_boundary(first.ts)?
            }
        }
        if let Some(hash) = &self.archive {
            ensure!(
                self.bars.is_empty()
                    && hash.len() == 64
                    && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "归档必须是唯一数据源，且使用 64 位内容摘要"
            );
        } else {
            ensure!(!self.bars.is_empty(), "缺少行情数据");
            let mut prior = None;
            for &bar in &self.bars {
                validate_next(prior, bar, self.interval_secs)?;
                prior = Some(bar);
            }
        }
        ensure!(
            self.references.len() == plan.strategy.references.len(),
            "联动行情与策略要求的来源不一致"
        );
        for cfg in &plan.strategy.references {
            let rows = self
                .references
                .get(&cfg.id)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow::anyhow!("缺少联动行情 {}", cfg.id))?;
            let mut prior = None;
            for &row in rows {
                validate_next(prior, row, cfg.interval_secs)?;
                prior = Some(row);
            }
        }
        if let Some((_, basis)) = plan.strategy.cross_market() {
            ensure!(!self.cross.is_empty(), "缺少联动分仓同步参照行情");
            let mut previous = None;
            for row in &self.cross {
                ensure!(
                    (300..=253402300799).contains(&row.ts)
                        && row.ts % 300 == 0
                        && previous.is_none_or(|t| row.ts == t + 300)
                        && (1e-12..=1e12).contains(&row.reference)
                        && row.spot.is_some() == (basis && row.ts % 3600 == 0)
                        && row
                            .spot
                            .is_none_or(|prices| prices.iter().all(|v| (1e-12..=1e12).contains(v))),
                    "联动行情缺失、重复或价格不合法"
                );
                previous = Some(row.ts);
            }
        } else {
            ensure!(self.cross.is_empty(), "未启用联动分仓，不能附加联动行情");
        }
        let mut last = 0;
        for item in &self.events {
            item.validate()?;
            ensure!(item.visible_at >= last, "事件须按首次可见时间排列");
            last = item.visible_at;
        }
        Ok(())
    }
}

pub fn validate_next(previous: Option<Bar>, next: Bar, interval: u32) -> Result<()> {
    next.validate(interval)?;
    if let Some(prev) = previous {
        ensure!(
            next.ts - prev.ts == i64::from(interval),
            "行情重复、逆序或缺口 {} → {}",
            prev.ts,
            next.ts
        );
        ensure!(
            next.visible() >= prev.visible(),
            "行情可见时间逆序 {}",
            next.ts
        );
    }
    Ok(())
}
