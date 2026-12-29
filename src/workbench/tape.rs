//! Every displayed timestamp is a bar open. Storage and engine timestamps
//! are exclusive ends. This boundary also prevents mixing unrelated feeds.
mod freeze;
use super::quotes;
use crate::{
    domain::{Bar, Instrument},
    market::archive::{self, Archive},
    storage::Store,
    workspace::Access,
};
use anyhow::{Result, ensure};
pub(super) use freeze::Freeze;
use std::path::PathBuf;

pub enum Source {
    Sample,
    Public,
    File {
        root: PathBuf,
        archive: Box<Archive>,
    },
}

impl Source {
    pub fn open(db: &Store, a: &Access, key: &str) -> Result<Self> {
        match key {
            "sample" => Ok(Self::Sample),
            "public" => Ok(Self::Public),
            _ => {
                let root = db.archive_root(&a.workspace, Some(key))?;
                ensure!(root.join(key).is_dir(), "行情版本不存在或不属于当前工作区");
                let archive = archive::metadata(&root, key)?;
                Ok(Self::File {
                    root,
                    archive: Box::new(archive),
                })
            }
        }
    }
    pub fn key(&self) -> &str {
        match self {
            Self::Sample => "sample",
            Self::Public => "public",
            Self::File { archive, .. } => &archive.id,
        }
    }
    pub fn network(&self) -> &'static str {
        match self {
            Self::Sample => "sample",
            Self::Public => "mainnet",
            Self::File { .. } => "archive",
        }
    }
    pub fn range(&self, now: i64) -> (i64, i64) {
        match self {
            Self::File { archive, .. } => {
                (archive.from - i64::from(archive.interval_secs), archive.to)
            }
            Self::Sample => (1_546_300_800, now),
            Self::Public => (1_514_764_800, now),
        }
    }
    // A chart only needs the USD-M base-volume convention. A regional
    // failure of exchangeInfo must not block rendering confirmed prices.
    // Never use this path for sizing, launching an account or a new job.
    pub(crate) async fn chart_instrument(&self, venue: &str, symbol: &str) -> Result<Instrument> {
        if matches!(self, Self::Public)
            && venue == "binance"
            && super::feeds::configured(crate::exchange::venue::Venue::Binance, symbol, false)
            && let Some(inst) = super::binance_daily::instrument(symbol)
        {
            return Ok(inst);
        }
        self.instrument(venue, symbol).await
    }

    pub async fn instrument(&self, venue: &str, symbol: &str) -> Result<Instrument> {
        ensure!(quotes::symbol_ok(symbol), "合约代码无效");
        if let Self::File { archive, .. } = self {
            ensure!(
                archive.instrument.symbol == symbol,
                "所选归档对应 {}，请切换合约或数据源",
                archive.instrument.symbol
            );
            return Ok(archive.instrument.clone());
        }
        let platform = venue.parse()?;
        if matches!(self, Self::Public) {
            return super::contracts::instrument(platform, symbol).await;
        }
        let (tick_size, unit) = match symbol {
            "BTC_USDT" => (0.1, 0.0001),
            "ETH_USDT" => (0.01, 0.01),
            "SOL_USDT" => (0.001, 0.1),
            _ => anyhow::bail!("示例行情只有 ETH、BTC 和 SOL"),
        };
        // Synthetic prices use a deterministic fixture. The unit representation
        // differs by venue, just like contracts vs base assets on a real tape.
        let (lot_size, contract_size) = match (platform, symbol) {
            (crate::exchange::venue::Venue::Gate, "ETH_USDT") => (0.1, unit),
            (crate::exchange::venue::Venue::Gate, _) => (1., unit),
            (crate::exchange::venue::Venue::Okx, "ETH_USDT") => (0.01, 0.1),
            (_, "ETH_USDT") => (0.001, 1.),
            _ => (unit, 1.),
        };
        Ok(Instrument {
            exchange: venue.to_owned(),
            symbol: symbol.to_owned(),
            tick_size,
            lot_size,
            contract_size,
        })
    }

    pub(crate) fn venue(&self, requested: Option<&str>) -> Result<String> {
        if let Source::File { archive, .. } = self {
            ensure!(
                requested.is_none_or(|v| v == archive.instrument.exchange),
                "归档所属平台为 {}，不能改作其他平台行情",
                archive.instrument.exchange
            );
            return Ok(archive.instrument.exchange.clone());
        }
        Ok(requested
            .unwrap_or("gate")
            .parse::<crate::exchange::venue::Venue>()?
            .id()
            .into())
    }

    pub async fn bars(
        &self,
        inst: &Instrument,
        unit: u32,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<Vec<Bar>> {
        ensure!(
            start >= 0
                && end >= start
                && end <= 253402300799
                && unit > 0
                && step >= unit
                && step.is_multiple_of(unit)
                && (end - start) / i64::from(step) <= 300_000,
            "行情范围无效或超过图表上限"
        );
        if end == start {
            return Ok(vec![]);
        }
        match self {
            Self::Sample => {
                ensure!(
                    step.is_multiple_of(10) && start >= self.range(end).0,
                    "示例图表请使用 2019 年以来的 10 秒整倍数周期"
                );
                let symbol = inst.symbol.clone();
                Ok(
                    tokio::task::spawn_blocking(move || {
                        sample(&symbol, start, end, step).collect()
                    })
                    .await?,
                )
            }
            Self::File {
                root,
                archive: meta,
            } => {
                let base = meta.interval_secs;
                ensure!(
                    unit.is_multiple_of(base),
                    "归档最小周期为 {base} 秒，请选择相应周期或更大周期"
                );
                let count = (end - start) / i64::from(base);
                let root = root.clone();
                let id = meta.id.clone();
                tokio::task::spawn_blocking(move || {
                    let mut candles = Candles::new(base, step, start, end);
                    archive::visit_window(&root, &id, Some(end + 1), count as usize + 1, |bar| {
                        candles.push(bar)
                    })?;
                    Ok(candles.rows)
                })
                .await?
            }
            Self::Public => {
                let base = if [10, 60, 300, 900, 1800, 3600, 14400, 86400].contains(&step)
                    && start % i64::from(step) == 0
                    && (step != 86400 || matches!(inst.exchange.as_str(), "gate" | "binance"))
                {
                    step
                } else if unit == 86400 {
                    14400
                } else {
                    unit
                };
                let rows = quotes::bars(inst, base, start, end).await?;
                Ok(aggregate(rows, base, step, start, end))
            }
        }
    }
}

fn add(out: &mut Bar, b: Bar) {
    // Do not let an independently verified no-trade slot establish an
    // opening or an extreme for a coarser candle.
    let empty = |v: &Bar| v.volume == 0. && v.liquidity_lots == Some(0);
    if empty(&b) {
        out.ts = b.ts;
        out.mark = b.mark;
        return;
    }
    if empty(out) {
        *out = b;
        return;
    }
    out.high = out.high.max(b.high);
    out.low = out.low.min(b.low);
    out.close = b.close;
    out.volume += b.volume;
    out.ts = b.ts;
    out.mark = b.mark;
}

pub(super) fn combine_tail(history: &[Bar], tail: Bar) -> Bar {
    let Some((first, rest)) = history.split_first() else {
        return tail;
    };
    let mut combined = *first;
    for &bar in rest {
        add(&mut combined, bar)
    }
    add(&mut combined, tail);
    combined
}

// Intrabar display is a partial fold of the same synthetic ten-second tape.
// Never project the high or low of an unfinished ten-second sample.
pub(super) fn sample_tail(symbol: &str, start: i64, now: i64) -> Bar {
    let price = |at| sample(symbol, at - 10, at, 10).next().unwrap().close;
    let end = now / 10 * 10;
    let mut partial = if end > start {
        sample(symbol, start, end, (end - start) as u32)
            .next()
            .unwrap()
    } else {
        let open = price(start);
        Bar {
            open,
            high: open,
            low: open,
            close: open,
            ..Default::default()
        }
    };
    let close = price(now);
    partial.high = partial.high.max(close);
    partial.low = partial.low.min(close);
    partial.close = close;
    partial
}

pub(super) fn aggregate(rows: Vec<Bar>, base: u32, step: u32, start: i64, end: i64) -> Vec<Bar> {
    let mut candles = Candles::new(base, step, start, end);
    for bar in rows {
        candles.push(bar);
    }
    candles.rows
}

struct Candles {
    base: i64,
    step: i64,
    start: i64,
    end: i64,
    bucket: Option<Bar>,
    rows: Vec<Bar>,
}

impl Candles {
    fn new(base: u32, step: u32, start: i64, end: i64) -> Self {
        Self {
            base: base.into(),
            step: step.into(),
            start,
            end,
            bucket: None,
            rows: Vec::new(),
        }
    }
    fn push(&mut self, b: Bar) {
        if b.ts <= self.start || b.ts > self.end {
            return;
        }
        let offset = (b.ts - self.start - self.base).rem_euclid(self.step);
        if offset == 0 {
            self.bucket = Some(b)
        } else if let Some(current) = &mut self.bucket {
            if current.ts + self.base == b.ts {
                add(current, b)
            } else {
                self.bucket = None
            }
        }
        if offset + self.base == self.step
            && let Some(bar) = self.bucket.take()
        {
            self.rows.push(bar)
        }
    }
}

// A repeatable, explicitly labelled, offline tape. Higher timeframes are
// folds of exactly the same 10 s bars as the intraday player and engine.
pub fn sample<'a>(
    symbol: &'a str,
    start: i64,
    end: i64,
    step: u32,
) -> impl Iterator<Item = Bar> + 'a {
    let (price, phase, tick) = match symbol {
        "BTC_USDT" => (67_000., 2.71, 0.1),
        "SOL_USDT" => (140., 1.3, 0.001),
        _ => (2600., 0., 0.01),
    };
    let price_at = move |ts: i64| {
        let m = (ts - 1_700_000_000) as f64 / 60.;
        let volatility = 0.38 + 0.24 * (m * 0.0026).sin();
        let cycle = (m * 0.00104 + phase).sin() * 0.037
            + volatility
                * ((m * 0.00091).cos() * 0.003
                    + (m * 0.0057 + phase).cos() * 0.017
                    + (m * 0.01587).sin() * 0.008
                    + (m * 0.05723 + phase).sin() * 0.0024
                    + (m * 0.3819).sin() * 0.0009
                    + (m * 2.721).cos() * 0.00046);
        (price * (1. + cycle) / tick).round() * tick
    };
    let step = i64::from(step);
    let mut open = price_at(start);
    ((start + step)..=end)
        .step_by(step as usize)
        .map(move |ts| {
            let mut result = Bar {
                ts,
                open,
                low: open,
                high: open,
                ..Default::default()
            };
            for t in (ts - step + 10..=ts).step_by(10) {
                let close = price_at(t);
                let perturb = (t / 10 * 331).rem_euclid(73);
                let wick = (price * 0.000002 * (1. + perturb as f64) / tick).ceil() * tick;
                result.high = result.high.max(close.max(open) + wick);
                result.low = result.low.min(close.min(open) - wick);
                result.volume += 1. + perturb as f64;
                result.close = close;
                open = close;
            }
            result
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intervals_are_consistent_and_never_fill_a_gap() {
        let start = 1_700_006_400;
        let end = start + 1800;
        let mut gran: Vec<_> = sample("ETH_USDT", start, end, 10).collect();
        let wide: Vec<_> = sample("ETH_USDT", start, end, 900).collect();
        assert_eq!(aggregate(gran.clone(), 10, 900, start, end), wide);
        gran.remove(10);
        assert_eq!(aggregate(gran, 10, 900, start, end), wide[1..]);
    }
}
