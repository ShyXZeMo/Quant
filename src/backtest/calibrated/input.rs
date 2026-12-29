//! Immutable, workspace-scoped inputs. Browsers provide a digest, never a file path.
use super::series::Series;
use crate::{domain::decode, engine::layered::Entry, strategy::layers::Policy};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
};

pub(crate) const PARTS: [&str; 6] = [
    "signals.json",
    "bars.bin",
    "marks.bin",
    "funding.bin",
    "trades.bin",
    "coverage.bin",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u32,
    venue: String,
    symbol: String,
    interval: u32,
    #[serde(default)]
    fallback_interval: Option<u32>,
    #[serde(default)]
    mark_interval: Option<u32>,
    #[serde(default)]
    replacements_hash: Option<String>,
    start: i64,
    until: i64,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Instruction {
    pub entry: Entry,
    pub stop_at: f64,
    pub stop: f64,
    pub units: i64,
    pub releases: Vec<Release>,
    /// The archive can end with an active reference position. Do not
    /// invent a reduction or discard its earlier signal at the boundary.
    #[serde(default)]
    pub unfinished: bool,
}
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub at: f64,
    pub cumulative: i64,
}

fn checked(path: &Path, max: u64, expected: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .context("未在当前工作区找到对应校准归档，请先导入本机归档")?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= max && hex::encode(Sha256::digest(&bytes)) == expected,
        "校准归档超过容量限制或指纹不匹配"
    );
    Ok(bytes)
}

fn instructions(path: &Path, expected: &str, cfg: &Policy) -> Result<Vec<Instruction>> {
    let bytes = checked(path, 64 * 1024 * 1024, expected)?;
    let rows: Vec<Instruction> = decode(&bytes)?;
    let mut ids = BTreeSet::new();
    let mut through = [cfg.calibrated.start as f64; 2];
    let mut last = [None; 2];
    let mut visible = cfg.calibrated.start as f64;
    for row in &rows {
        row.entry.validate(cfg)?;
        let e = &row.entry;
        let side = usize::from(cfg.hedge && e.side < 0);
        ensure!(
            ids.insert(e.id)
                && e.at >= through[side]
                && row.stop_at >= visible
                && last[side].is_none_or(|t| e.at > t)
                && (1e-12..=1e12).contains(&row.stop)
                && row.stop_at >= e.at
                && row.stop_at < cfg.calibrated.until as f64
                && (1..=1_000_000_000_000i64).contains(&row.units)
                && row.releases.len() <= 256,
            "校准信号重复、重叠或缺少退出事件"
        );
        last[side] = Some(e.at);
        visible = row.stop_at;
        let mut prior = row.stop_at;
        let mut amount = 0;
        for r in &row.releases {
            ensure!(
                r.at >= prior
                    && r.at < cfg.calibrated.until as f64
                    && r.cumulative > amount
                    && r.cumulative <= row.units,
                "退出事件乱序或累计数量无效"
            );
            prior = r.at;
            amount = r.cumulative;
        }
        through[side] = if row.unfinished { f64::INFINITY } else { prior };
        ensure!(
            (amount < row.units) == row.unfinished,
            "退出事件未结清参考数量或末笔标记不符"
        );
    }
    Ok(rows)
}

#[derive(Default)]
pub(crate) struct Funding(pub Vec<[f64; 2]>);
impl Funding {
    pub fn through(&self, t: f64) -> usize {
        self.0.partition_point(|v| v[0] <= t)
    }
    pub fn cumulative(&self, through: usize) -> f64 {
        if through == 0 {
            0.
        } else {
            self.0[through - 1][1]
        }
    }
    pub fn delta(&self, from: f64, through: f64) -> f64 {
        self.cumulative(self.through(through)) - self.cumulative(self.through(from))
    }
}

pub(crate) struct Tape {
    pub(super) replacements_hash: Option<String>,
    pub bars: Series<7>,
    pub marks: Series<2>,
    pub trades: Series<3>,
    pub funding: Funding,
    pub coverage: Vec<u8>,
    pub fallback: i64,
    pub start: i64,
    pub step: i64,
}

pub(crate) fn bundle_ready(path: &Path) -> bool {
    path.join("manifest.json").is_file()
        && path.join("bars.index").is_file()
        && PARTS.iter().all(|file| path.join(file).is_file())
}

fn manifest(path: &Path, archive: &str) -> Result<Index> {
    let bytes = checked(&path.join("manifest.json"), 16384, archive)?;
    let idx: Index = decode(&bytes)?;
    ensure!(
        idx.version == 1
            && idx.files.len() == PARTS.len()
            && PARTS.iter().all(|k| idx.files.contains_key(*k)),
        "校准归档版本或文件清单不匹配"
    );
    Ok(idx)
}

/// Backups already hashed each file. Compare those digests and the chart
/// index header without scanning a multi-gigabyte tape a second time.
pub(crate) fn bundle_hashes(path: &Path, archive: &str) -> Result<BTreeMap<String, String>> {
    let idx = manifest(path, archive)?;
    Series::<7>::indexed(&path.join("bars.bin"), &path.join("bars.index"), archive)?;
    Ok(idx.files)
}

/// Compact backups retain decisions and their content-addressed index only.
pub(crate) fn decision_hash(path: &Path, archive: &str) -> Result<String> {
    Ok(manifest(path, archive)?.files["signals.json"].clone())
}

pub(super) fn open(
    dir: &Path,
    cfg: &Policy,
    mut tick: impl FnMut() -> Result<()>,
) -> Result<(Tape, Vec<Instruction>)> {
    let s = &cfg.calibrated;
    let index = manifest(dir, &s.archive)?;
    let rows = read_instructions(dir, cfg, &index)?;
    Ok((read_prices(dir, &index, &mut tick)?, rows))
}

/// Project admissions only. Reading the signal layer on a chart must not
/// replay the price tape or expose later exits, features, or position sizes.
pub(crate) fn admissions(dir: &Path, cfg: &Policy) -> Result<Vec<(f64, Entry)>> {
    let index = manifest(dir, &cfg.calibrated.archive)?;
    Ok(read_instructions(dir, cfg, &index)?
        .into_iter()
        .map(|r| (r.stop_at, r.entry))
        .collect())
}

fn read_instructions(dir: &Path, cfg: &Policy, index: &Index) -> Result<Vec<Instruction>> {
    let s = &cfg.calibrated;
    let m = &cfg.context;
    ensure!(
        index.venue == m.venue
            && index.symbol == m.contract
            && index.start == s.start
            && index.until == s.until
            && index.interval == m.interval,
        "校准指令的合约、时间、采样周期或清单与策略不匹配"
    );
    instructions(&dir.join("signals.json"), &index.files["signals.json"], cfg)
}

/// A tape can also drive a standard strategy, with no precomputed decisions.
pub(crate) fn prices(
    dir: &Path,
    archive: &str,
    job: &crate::config::Job,
    mut tick: impl FnMut() -> Result<()>,
) -> Result<Tape> {
    let index = manifest(dir, archive)?;
    let clock = job.data.ordered.as_ref().context("缺少逐笔回放参数")?;
    ensure!(
        index.replacements_hash.is_none()
            && index.venue == job.instrument.exchange
            && index.symbol == job.instrument.symbol
            && index.interval == job.data.interval_secs
            && index.interval > 0
            && index.start > 0
            && index.start <= job.data.trade_from.context("缺少起点")?
            && index.until >= clock.until
            && index.until <= 8_000_000_000,
        "归档与任务的合约、周期或时间范围不一致"
    );
    ensure!(
        checked(&dir.join("signals.json"), 2, &index.files["signals.json"])? == b"[]",
        "原始行情不能附带预计算决策"
    );
    read_prices(dir, &index, &mut tick)
}

/// After splitting the last native candle, one or more trailing slots can
/// legitimately have no prints. This never extends a truncated native file.
pub(crate) fn verified_tail(coverage: &[u8], last: i64, until: i64, step: i64, width: i64) -> bool {
    let gap = until - last;
    gap > 0
        && gap < width
        && gap % step == 0
        && coverage
            .iter()
            .rev()
            .take((gap / step) as usize)
            .filter(|&&v| v == 1)
            .count()
            == (gap / step) as usize
}

fn read_prices(dir: &Path, index: &Index, mut tick: impl FnMut() -> Result<()>) -> Result<Tape> {
    let h = &index.files;
    let step = i64::from(index.interval);
    let start = index.start;
    let fallback = i64::from(index.fallback_interval.unwrap_or(index.interval));
    ensure!(
        fallback >= step && fallback % step == 0 && fallback <= 86400,
        "历史估算跨度无效"
    );
    ensure!(
        index
            .mark_interval
            .is_none_or(|s| matches!(s, 60 | 300 | 900 | 1800 | 3600 | 14400)),
        "历史标记价周期无效"
    );
    let mark_width = fallback.max(i64::from(index.mark_interval.unwrap_or(0)));
    let count = ((index.until - start) / step) as u64;
    let coverage = checked(
        &dir.join("coverage.bin"),
        count.min(256 * 1024 * 1024),
        &h["coverage.bin"],
    )?;
    ensure!(
        coverage.len() as u64 == count && coverage.iter().all(|x| *x <= 1),
        "逐笔覆盖标记无效"
    );
    let price = |n: f64| (1e-12..=1e12).contains(&n);
    let mut last = 0.;
    let mut open = 0.;
    let mut bars = Series::open(
        &dir.join("bars.bin"),
        &h["bars.bin"],
        |[at, p, first, opening, high, low, volume]| {
            let valid = at > last
                && at % step as f64 == 0.
                && first >= open
                && (first >= at - step as f64
                    || (at % fallback as f64 == 0.
                        && first >= at - fallback as f64
                        && first >= last
                        && (at <= start as f64
                            || coverage
                                .get(((at as i64 - start) / step).saturating_sub(1) as usize)
                                == Some(&0))))
                && (first < at || first == at && volume == 0. && low == high)
                && price(p)
                && price(opening)
                && price(low)
                && price(high)
                && (0.0..=1e21).contains(&volume)
                && low <= opening.min(p)
                && high >= opening.max(p);
            last = at;
            open = first;
            valid
        },
        &mut tick,
    )?;
    let mut marks = Series::open(
        &dir.join("marks.bin"),
        &h["marks.bin"],
        |[at, p]| at > 0. && price(p),
        &mut tick,
    )?;
    ensure!(
        bars.len > 0
            && marks.len > 0
            && (bars.row(bars.len - 1)?[0] >= index.until as f64
                || verified_tail(
                    &coverage,
                    bars.row(bars.len - 1)?[0] as i64,
                    index.until,
                    step,
                    fallback
                ))
            && marks.row(0)?[0] <= start as f64
            && marks.row(marks.len - 1)?[0] >= index.until as f64 - mark_width as f64,
        "归档缺少区间行情或标记价格"
    );
    let trades = Series::open(
        &dir.join("trades.bin"),
        &h["trades.bin"],
        |[at, p, units]| {
            (start as f64 * 1e6..index.until as f64 * 1e6).contains(&at)
                && at.fract() == 0.
                && price(p)
                && price(units)
        },
        &mut tick,
    )?;
    let mut history = Series::open(
        &dir.join("funding.bin"),
        &h["funding.bin"],
        |[at, c]| at > 0. && c.abs() <= 1e12,
        &mut tick,
    )?;
    ensure!(history.len <= 1_000_000, "资金费结算记录过多");
    let mut funding = Funding::default();
    for i in 0..history.len {
        let row = history.row(i)?;
        ensure!(
            funding.0.last().is_none_or(|prev| prev[0] < row[0]),
            "资金费结算时点重复"
        );
        funding.0.push(row);
    }
    Ok(Tape {
        replacements_hash: index.replacements_hash.clone(),
        bars,
        marks,
        trades,
        funding,
        coverage,
        fallback,
        start,
        step,
    })
}

/// A chart is a projection of the same frozen bars as the fills. Read just
/// the affected pages and leave entirely missing intervals empty.
pub(crate) struct Chart {
    pub venue: String,
    pub symbol: String,
    pub start: i64,
    pub until: i64,
    step: u32,
    data: Series<7>,
}
impl Chart {
    pub fn open(dir: &Path, archive: &str) -> Result<Self> {
        let idx = manifest(dir, archive)?;
        let data = Series::indexed(&dir.join("bars.bin"), &dir.join("bars.index"), archive)?;
        ensure!(
            idx.interval > 0 && idx.start > 0 && idx.until > idx.start,
            "图表区间无效"
        );
        Ok(Self {
            venue: idx.venue,
            symbol: idx.symbol,
            start: idx.start,
            until: idx.until,
            step: idx.interval,
            data,
        })
    }
    pub fn window(&mut self, from: i64, until: i64, step: u32) -> Result<Vec<crate::domain::Bar>> {
        use crate::domain::Bar;
        ensure!(
            step > 0 && step.is_multiple_of(self.step),
            "图表周期须是校准归档采样周期的整数倍"
        );
        let mut rows: Vec<Bar> = vec![];
        let width = i64::from(step);
        let last = self.data.upper(until.min(self.until) as f64)?;
        for i in self.data.upper(from.max(self.start) as f64)?..last {
            let [t, close, _, open, high, low, volume] = self.data.row(i)?;
            let end = from + ((t as i64 - from - 1) / width + 1) * width;
            if end > until || end > self.until || end - width < self.start {
                continue;
            }
            if let Some(current) = rows.last_mut().filter(|b| b.ts == end) {
                current.high = current.high.max(high);
                current.low = current.low.min(low);
                current.close = close;
                current.volume += volume;
            } else {
                rows.push(Bar {
                    ts: end,
                    open,
                    high,
                    low,
                    close,
                    volume,
                    ..Default::default()
                })
            }
        }
        Ok(rows)
    }
}
