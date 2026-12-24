//! Event studies compare the same closed-price windows at publication and
//! at first visibility. Missing windows stay missing, never a zero return.
use super::tape::Source;
use crate::{
    domain::{Bar, Instrument},
    market::EventCursor,
    strategy::events::{FactorConfig, FactorTape, Matched},
};
use anyhow::{Context, Result, ensure};
use chrono::{Months, NaiveDate};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::{sync::Semaphore, task::JoinSet};

const MINUTES: [i64; 5] = [5, 15, 30, 60, 120];
static SLOTS: Semaphore = Semaphore::const_new(2);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Study {
    events: FactorConfig,
    start: Option<u32>,
    end: Option<u32>,
    symbol: Option<String>,
    exchange: Option<String>,
    #[serde(default)]
    preview: bool,
}
fn month(n: Option<u32>, skip: u32) -> Result<i64> {
    let n = n.context("请选择研究月份")?;
    Ok(NaiveDate::from_ymd_opt((n / 100) as i32, n % 100, 1)
        .and_then(|m| m.checked_add_months(Months::new(skip)))
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .context("无效月份")?
        .and_utc()
        .timestamp())
}

#[derive(Clone, Copy, Debug)]
struct Window {
    returns: [f64; 5],
    highs: [f64; 5],
    lows: [f64; 5],
    prior: f64,
}
fn window(bars: &[Bar], visible: i64, step: i64) -> Option<Window> {
    let start = (visible + step - 1) / step * step;
    let at = bars.binary_search_by_key(&start, |b| b.ts).ok()?;
    let first = bars.get(at)?;
    let prior = bars.get(at.checked_sub((3600 / step) as usize)?)?;
    let mut result = Window {
        returns: [0.; 5],
        highs: [0.; 5],
        lows: [0.; 5],
        prior: first.close / prior.close - 1.,
    };
    let change = |n: f64| 100. * (n / first.close - 1.);
    for (i, minutes) in MINUTES.iter().enumerate() {
        let end = at + (minutes * 60 / step) as usize;
        let future = bars.get(at + 1..=end)?;
        result.returns[i] = change(future.last()?.close);
        result.highs[i] = change(future.iter().map(|b| b.high).reduce(f64::max)?);
        result.lows[i] = change(future.iter().map(|b| b.low).reduce(f64::min)?);
    }
    Some(result)
}

struct Prices {
    source: Source,
    inst: Instrument,
    step: u32,
    lo: i64,
    hi: i64,
}
impl Prices {
    async fn measure(&self, t: i64) -> Result<Window> {
        let w = i64::from(self.step);
        let close = (t + w - 1) / w * w;
        let (from, until) = (close - 3600 - w, close + 7200);
        ensure!(from >= self.lo && until <= self.hi, "时点超出行情范围");
        let bars = self
            .source
            .bars(&self.inst, self.step, self.step, from, until)
            .await?;
        super::replay::check_range(&bars, self.step, from, until)?;
        window(&bars, t, w).context("缺少完整的事件窗口")
    }
}
struct Sample<'a> {
    event: &'a Matched,
    window: Window,
    headline: Option<Window>,
}
fn rate(n: usize, denom: usize) -> Option<f64> {
    std::num::NonZeroUsize::new(denom).map(|total| n as f64 / total.get() as f64)
}
fn average(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn stats(rows: &[(Window, Option<f64>)], i: usize) -> Value {
    let mut values = Vec::new();
    let (mut predicted, mut hits) = (0, 0);
    let mut high: Option<f64> = None;
    let mut low: Option<f64> = None;
    for (w, score) in rows {
        let v = w.returns[i];
        values.push(v);
        high = Some(high.map_or(w.highs[i], |n| n.max(w.highs[i])));
        low = Some(low.map_or(w.lows[i], |n| n.min(w.lows[i])));
        if let Some(s) = score.filter(|s| *s != 0.) {
            predicted += 1;
            hits += usize::from(v * s > 0.);
        }
    }
    let n = values.len();
    json!({"minutes":MINUTES[i],"n":n,"mean":average(&values),"high":high,"low":low,
        "up":rate(values.iter().filter(|v|**v>0.).count(),n),"down":rate(values.iter().filter(|v|**v<0.).count(),n),
        "predicted":predicted,"hit":rate(hits,predicted)})
}

fn learning(rows: &[Sample<'_>], index: usize) -> Value {
    let entries: Vec<_> = rows
        .iter()
        .filter(|r| r.event.rule == index && r.event.score.is_some_and(|v| v != 0.))
        .collect();
    let (train, test) = entries.split_at(entries.len() * 7 / 10);
    if train.len() < 5 {
        return json!({"index":index,"ready":false});
    }
    let hit = |rows: &[&Sample<'_>], i: usize| {
        rows.iter()
            .filter(|r| r.event.score.unwrap_or(0.) * r.window.returns[i] > 0.)
            .count()
    };
    // Choose the shortest tied horizon without looking at holdout returns.
    let i = (0..MINUTES.len())
        .rev()
        .max_by_key(|&i| hit(train, i))
        .unwrap();
    let estimate = rate(hit(train, i), train.len()).unwrap_or(0.);
    let strength = (estimate * 2. - 1.).max(0.) * (train.len() as f64 / (train.len() as f64 + 10.));
    json!({"index":index,"minutes":MINUTES[i],"ready":test.len()>=3,
        "train":{"n":train.len(),"hit":estimate},"test":{"n":test.len(),"hit":rate(hit(test,i),test.len())},
        "weight":(strength*1000.).round()/1000.})
}

fn impact(rows: &[Sample<'_>]) -> Vec<Value> {
    let mut groups = BTreeMap::<&str, Vec<&Sample<'_>>>::new();
    for row in rows {
        groups.entry(&row.event.source).or_default().push(row);
    }
    let mut result = Vec::new();
    for (source, entries) in groups {
        let mut values = Vec::new();
        let (mut pairs, mut headline, mut delayed) = (0, 0, 0);
        for row in entries {
            values.push(row.window.returns[2].abs());
            if let (Some(w), Some(score)) = (row.headline, row.event.score.filter(|s| *s != 0.)) {
                pairs += 1;
                headline += usize::from(w.returns[2] * score > 0.);
                delayed += usize::from(row.window.returns[2] * score > 0.);
            }
        }
        values.sort_by(f64::total_cmp);
        let n = values.len();
        let median = (values[n / 2] + values[(n - 1) / 2]) * 0.5;
        result.push(
            json!({"source":source,"n":n,"mean_abs":average(&values),"median_abs":median,
            "pairs":pairs,"headline_hit":headline,"delayed_hit":delayed}),
        );
    }
    result.sort_by(|a, b| {
        b["median_abs"]
            .as_f64()
            .partial_cmp(&a["median_abs"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    result
}

fn report(
    tape: &FactorTape,
    events: &[&Matched],
    prices: &BTreeMap<i64, Window>,
    label: &str,
    errors: Option<String>,
) -> Value {
    let mut cursor = EventCursor::default();
    let mut measured = BTreeMap::new();
    let mut rows = Vec::new();
    let mut details = vec![];
    let mut seen = BTreeSet::new();
    for &e in events {
        seen.insert(e.seen);
        let mut returns = json!({});
        if let Some(&w) = prices.get(&e.seen) {
            measured
                .entry(e.seen)
                .or_insert_with(|| (w, cursor.factors(tape, e.seen).event_score));
            rows.push(Sample {
                event: e,
                window: w,
                headline: prices.get(&e.published).copied(),
            });
            for (i, m) in MINUTES.iter().enumerate() {
                returns[m.to_string()] = json!(w.returns[i]);
            }
        }
        details.push(json!({"ts":e.seen,"published":e.published,"source":e.source,"rule":e.rule,"title":e.title,
            "url":e.url,"score":e.score,"surprise":e.surprise,"returns":returns}));
    }
    let combined: Vec<_> = measured.values().copied().collect();
    let horizons: Vec<_> = (0..MINUTES.len()).map(|i| stats(&combined, i)).collect();
    let mut regimes = json!({});
    for name in ["up", "flat", "down"] {
        let selected: Vec<_> = combined
            .iter()
            .copied()
            .filter(|(w, _)| {
                name == if w.prior > 0.001 {
                    "up"
                } else if w.prior < -0.001 {
                    "down"
                } else {
                    "flat"
                }
            })
            .collect();
        regimes[name] = stats(&selected, 2);
    }
    let rules: Vec<_> = (0..tape.rules).map(|i| learning(&rows, i)).collect();
    let missing = if measured.len() < seen.len() {
        format!(
            " 缺少完整行情的时点不计入统计。{}",
            errors.unwrap_or_default()
        )
    } else {
        String::new()
    };
    json!({"measured":measured.len(),"matched_times":seen.len(),"details":details,"regimes":regimes,
        "coverage":{"model_delay":tape.delay,"from":tape.from,"until":tape.until},"impact":impact(&rows),
        "learning":{"rules":rules},"horizons":horizons,
        "note":format!("{label} · 从首次可见时或之后的首个收盘价起算，同一时刻合并统计。前一小时涨跌在 ±0.1% 内记为持平。{missing}")})
}

impl Study {
    pub async fn run(self, source: Source, now: i64) -> Result<Value> {
        let tape = self.events.compile()?.factors.context("请选择事件规则")?;
        let (lo, hi) = source.range(now);
        if self.preview {
            let values = EventCursor::default().factors(&tape, hi);
            return Ok(json!({"asof":now,"values":values,"from":tape.from,"until":tape.until}));
        }
        let _slot = SLOTS
            .try_acquire()
            .context("正在进行其他事件研究，请稍后重试")?;
        let from = month(self.start, 0)?.max(tape.from);
        let until = month(self.end, 1)?.min(tape.until).min(hi);
        ensure!(from < until, "所选月份与事件和行情覆盖区间不相交");
        let symbol = self.symbol.context("请选择交易合约")?;
        let venue = source.venue(self.exchange.as_deref())?;
        let step = match &source {
            Source::File { archive, .. } => archive.interval_secs,
            _ => 60,
        };
        ensure!(
            step > 0 && 300u32.is_multiple_of(step),
            "事件对照需要 5 分钟或更细且能整除 5 分钟的行情"
        );
        let inst = source.instrument(&venue, &symbol).await?;
        let label = format!(
            "{} · {venue} · {symbol} · {step} 秒",
            match &source {
                Source::File { .. } => "本地归档",
                Source::Sample => "示例行情",
                Source::Public => "公开行情",
            }
        );
        let input = Arc::new(Prices {
            source,
            inst,
            step,
            lo,
            hi,
        });
        let events: Vec<_> = tape
            .items
            .iter()
            .filter(|r| r.seen >= from && r.seen < until)
            .collect();
        let times: BTreeSet<_> = events.iter().flat_map(|r| [r.seen, r.published]).collect();
        let mut windows = BTreeMap::new();
        let mut first = None;
        let mut work = JoinSet::new();
        let mut times = times.into_iter();
        loop {
            while work.len() < 3 {
                let Some(t) = times.next() else { break };
                let data = input.clone();
                work.spawn(async move { (t, data.measure(t).await) });
            }
            let Some(result) = work.join_next().await else {
                break;
            };
            match result? {
                (t, Ok(w)) => {
                    windows.insert(t, w);
                }
                (_, Err(e)) => {
                    first.get_or_insert_with(|| e.to_string());
                }
            }
        }
        Ok(report(&tape, &events, &windows, &label, first))
    }
}
