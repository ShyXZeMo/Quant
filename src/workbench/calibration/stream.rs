//! Drive the chronological signal clock from validated, indexed input pages.
//! A quote received after the current observation can never trigger a fill at it.
use super::dataset::Bundle;
use crate::{
    backtest::calibrated::Series,
    domain::Bar,
    engine::layered::Entry,
    learning::{
        release::{Projection, Reduction},
        runner::{Cursor, Pipeline, Sink, Sources},
    },
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
pub struct Decision {
    pub entry: Entry,
    pub stop: f64,
    pub stop_at: f64,
    pub units: i64,
    pub releases: Vec<Reduction>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
}

use crate::engine::layered::path::Reference;
impl From<&Projection> for Reference {
    fn from(p: &Projection) -> Self {
        let a = p.order;
        let s = a.pulse;
        let mut features = BTreeMap::from([
            ("warning".to_owned(), f64::from(a.warning)),
            ("volatility".to_owned(), s.volatility()),
            ("growth".to_owned(), s.frame.growth),
            ("adx".to_owned(), s.frame.adx),
            ("score".to_owned(), a.score),
        ]);
        if let Some(v) = s.rank {
            features.insert("rank".into(), v);
        }
        if let Some(v) = s.percentile {
            features.insert("percentile".into(), v);
        }
        Self {
            entry: Entry {
                id: s.at,
                side: a.side,
                at: a.at as f64,
                quote: a.price,
                mark: a.mark,
                atr: s.frame.atr,
                features,
            },
            stop: p.stop,
            stop_at: p.start,
            units: p.units as i64,
        }
    }
}

impl From<&Projection> for Decision {
    fn from(p: &Projection) -> Self {
        let Reference {
            entry,
            stop,
            stop_at,
            units,
        } = p.into();
        Self {
            entry,
            stop,
            stop_at,
            units,
            releases: p.releases.clone(),
            unfinished: !p.done(),
        }
    }
}
#[derive(Default)]
pub(super) struct Ledger(pub Vec<Decision>);
impl Sink for Ledger {
    fn decision(&mut self, p: Projection) -> Result<()> {
        ensure!(self.0.len() < 100000, "精细撮合最多支持十万次独立入场");
        self.0.push(Decision::from(&p));
        Ok(())
    }
}
impl Ledger {
    pub fn complete(mut self, cursor: &Cursor, price: bool, until: i64) -> Vec<Decision> {
        for p in cursor.references() {
            self.0.push(Decision::from(p));
        }
        // Opposite sides may finish in reverse order. At equal times
        // the order of admissions, not the later exits, determines priority.
        self.0.sort_by(|a, b| {
            a.stop_at
                .total_cmp(&b.stop_at)
                .then_with(|| a.entry.id.cmp(&b.entry.id))
        });
        self.0.retain(|r| r.stop_at < until as f64);
        for row in &mut self.0 {
            if !price {
                row.entry.features.remove("score");
            }
            row.releases.retain(|r| r.at < until as f64);
            row.unfinished = row.releases.last().is_none_or(|r| r.cumulative < row.units);
        }
        self.0
    }
}

struct Reader<const N: usize> {
    rows: Series<N>,
    next: usize,
    look: Option<[f64; N]>,
}
impl<const N: usize> Reader<N> {
    fn new(mut rows: Series<N>, start: i64) -> Result<Self> {
        let next = rows.upper(start as f64)?;
        Ok(Self {
            rows,
            next,
            look: None,
        })
    }
    fn through(&mut self, t: f64) -> Result<Option<[f64; N]>> {
        if self.look.is_none() && self.next < self.rows.len {
            self.look = Some(self.rows.row(self.next)?);
            self.next += 1;
        }
        if self.look.is_some_and(|v| v[0] <= t) {
            Ok(self.look.take())
        } else {
            Ok(None)
        }
    }
}

pub(super) fn scan(
    data: &Bundle,
    p: &Pipeline,
    source: &Sources,
    cursor: &mut Cursor,
    out: &mut impl Sink,
    tick: &mut impl FnMut(u64) -> Result<()>,
) -> Result<()> {
    let index = &data.index;
    let until = index.until;
    let base = &data.path;
    if cursor.last == 0 {
        cursor.prime(p, source.candles, index.start, out)?;
    }
    let start = cursor.last;
    let mut five = source.candles.partition_point(|v| v[0] <= start as f64);
    let mut previous = 0.;
    let mut bars = Series::open(
        &base.join("bars.bin"),
        &index.files["bars.bin"],
        |row: [f64; 7]| {
            let [t, c, first, o, h, l, volume] = row;
            let valid = t > previous
                && t % p.step as f64 == 0.
                && first >= t - p.step as f64
                && first < t
                && l > 0.
                && h <= 1e12
                && l <= c.min(o)
                && h >= c.max(o)
                && (0.0..=1e21).contains(&volume);
            previous = t;
            valid
        },
        &mut || tick(0),
    )?;
    let mut marks = Series::open(
        &base.join("marks.bin"),
        &index.files["marks.bin"],
        |v: [f64; 2]| v[0] > 0. && (1e-12..=1e12).contains(&v[1]),
        &mut || tick(0),
    )?;
    let mut funding = Series::open(
        &base.join("funding.bin"),
        &index.files["funding.bin"],
        |v: [f64; 2]| v[0] > 0. && v[1].abs() <= 1e12,
        &mut || tick(0),
    )?;
    let begin = bars.upper(start as f64)?;
    let end = bars.upper(until as f64)?;
    ensure!(
        end > begin && bars.row(end - 1)?[0] == until as f64,
        "行情尚未覆盖到要求的收盘时间"
    );
    cursor.mark = marks.known(start as f64)?[1];
    let known = funding.upper(start as f64)?;
    cursor.funding = if known == 0 {
        0.
    } else {
        funding.row(known - 1)?[1]
    };
    let mut marks = Reader::new(marks, start)?;
    let mut funding = Reader::new(funding, start)?;
    let mut checked = begin;
    for i in begin..end {
        let row = bars.row(i)?;
        let [ts, close, first, open, high, low, volume] = row;
        let t = ts as i64;
        // No trade at a five-minute boundary does not cancel that independent
        // candle close. Settle the intervening observations in clock order.
        while let Some(k) = source.candles.get(five).filter(|k| k[0] < ts) {
            while let Some([u, v]) = funding.through(k[0])? {
                cursor.fund(p, u, v);
            }
            while let Some([u, y]) = marks.through(k[0])? {
                cursor.mark(p, u, y, out)?;
            }
            cursor.commit(p, *k, out)?;
            five += 1;
        }
        while let Some([u, y]) = marks.through(first)? {
            cursor.mark(p, u, y, out)?;
        }
        cursor.opening(p, source, row, out)?;
        while let Some([u, v]) = funding.through(ts)? {
            cursor.fund(p, u, v);
        }
        while let Some([u, y]) = marks.through(ts)? {
            cursor.mark(p, u, y, out)?;
        }
        let candle = source.candles.get(five).copied().filter(|k| k[0] == ts);
        five += usize::from(candle.is_some());
        let bar = Bar {
            ts: t,
            open,
            high,
            low,
            close,
            volume,
            mark: Some(cursor.mark),
            ..Default::default()
        };
        cursor.sample(p, source, bar, first, candle, out)?;
        if i + 1 >= checked + 32768 {
            tick((i + 1 - checked) as u64)?;
            checked = i + 1;
        }
    }
    cursor.refresh(p, source, until)?;
    tick((end - checked) as u64)
}
