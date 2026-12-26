//! Point-in-time price features and portable regression/tree ensembles.
//! Nothing executable is read from a model. The symbol names belong to the
//! input binding, so the same model schema works with any asset and reference.
pub(crate) mod train;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Candle = [f64; 5]; // close time, open, high, low, close
type Features = BTreeMap<String, f32>;

pub struct Prices<'a> {
    pub asset: &'a [Candle],
    pub minute: &'a [Candle],
    pub reference: &'a [Candle],
    pub spot: &'a [Candle],
}
fn window(data: &[Candle], end: i64, n: usize, step: i64) -> Option<&[Candle]> {
    let j = data.partition_point(|r| r[0] <= end as f64);
    let first = j.checked_sub(n)?;
    (data[first][0] == (end - step * (n - 1) as i64) as f64 && data[j - 1][0] == end as f64)
        .then_some(&data[first..j])
}
fn range(bars: &[Candle]) -> (f64, f64) {
    bars.iter()
        .fold((f64::NEG_INFINITY, f64::INFINITY), |(h, l), x| {
            (h.max(x[2]), l.min(x[3]))
        })
}

fn series(out: &mut Features, tag: &str, data: &[Candle], at: i64, step: i64, windows: &[usize]) {
    let t = at / step * step;
    let ratio = |a: f64, b: f64| if b.abs() > 1e-12 { a / b } else { f64::NAN };
    for &n in windows {
        let Some(bars) = window(data, t, n + 1, step) else {
            continue;
        };
        let mut ret = 0.;
        let mut squares = 0.;
        for pair in bars.windows(2) {
            let x = (pair[1][4] / pair[0][4]).ln();
            ret += x;
            squares += x * x;
        }
        let minutes = n * step as usize / 60;
        let mut put = |key: &str, value: f64| {
            out.insert(format!("{tag}{minutes}_{key}"), value as f32);
        };
        put("ret", ret * 100.);
        if !matches!(tag, "asset" | "min") {
            continue;
        }
        let (high, low) = range(&bars[1..]);
        let close = bars[n][4];
        put("loc", ratio(2. * close - low - high, high - low));
        put("range", 100. * (high / low).ln());
        put(
            "eff",
            ratio(ret, bars[1..].iter().map(|r| r[2] / r[3] - 1.).sum()),
        );
        if tag == "asset"
            && n <= 12
            && let Some(prev) = window(data, t - n as i64 * step, 12, step)
        {
            let (top, bottom) = range(prev);
            put("trap_hi", f64::from(high > top && close < top));
            put("trap_lo", f64::from(low < bottom && close > bottom));
        }
        if tag == "asset" && n > 1 {
            out.insert(
                format!("rel{minutes}_sigma"),
                (100. * squares.sqrt()) as f32,
            );
        }
    }
}
impl Prices<'_> {
    pub fn features(&self, at: i64, delay: u32) -> Features {
        let now = at - i64::from(delay);
        let mut out = Features::new();
        for (tag, bars) in [
            ("asset", self.asset),
            ("ref", self.reference),
            ("spot", self.spot),
        ] {
            series(&mut out, tag, bars, now, 300, &[1, 3, 12, 48, 288]);
        }
        series(&mut out, "min", self.minute, now, 60, &[1, 3, 10]);
        for n in [15, 60, 240, 1440] {
            for tag in ["spot", "ref"] {
                if let Some((&a, &b)) = out
                    .get(&format!("asset{n}_ret"))
                    .zip(out.get(&format!("{tag}{n}_ret")))
                {
                    out.insert(format!("rel{n}_{tag}_ret"), a - b);
                }
            }
        }
        for days in [1, 7] {
            let t = std::f64::consts::TAU * (at as f64 / 86400.) / days as f64;
            out.insert(format!("sin{days}"), t.sin() as f32);
            out.insert(format!("cos{days}"), t.cos() as f32);
        }
        out
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Missing {
    None,
    Zero,
    NaN,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum Tree {
    Leaf(f64),
    Split(usize, f64, Missing, bool, Box<Tree>, Box<Tree>),
}
impl Tree {
    fn valid(&self, n: usize, depth: u32) -> bool {
        match self {
            Self::Leaf(x) => x.is_finite(),
            Self::Split(i, threshold, _, _, l, r) => {
                depth < 16
                    && *i < n
                    && threshold.is_finite()
                    && l.valid(n, depth + 1)
                    && r.valid(n, depth + 1)
            }
        }
    }
    fn predict(&self, values: &[f32]) -> f64 {
        match self {
            Self::Leaf(x) => *x,
            Self::Split(i, level, missing, default, l, r) => {
                let mut v = f64::from(values[*i]);
                if matches!(missing, Missing::None) && v.is_nan() {
                    v = 0.;
                }
                let left = if v.is_nan() || (matches!(missing, Missing::Zero) && v.abs() < 1e-35) {
                    *default
                } else {
                    v <= *level
                };
                if left { l } else { r }.predict(values)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ensemble {
    pub cut: i64,
    fit_last: f64,
    cal_end: f64,
    columns: Vec<String>,
    linear: (Vec<f32>, Vec<f32>, Vec<[f64; 6]>, [f64; 6]),
    trees: [Vec<Tree>; 5],
    ridge_cal: [Vec<f64>; 6],
    tree_cal: [Vec<f64>; 6],
}
impl Ensemble {
    pub fn validate(&self) -> Result<()> {
        let n = self.columns.len();
        let (mean, sd, b, _) = &self.linear;
        ensure!(
            self.cut > 0
                && self.fit_last > 0.
                && self.fit_last < self.cal_end
                && self.cal_end < self.cut as f64,
            "价格校准时钟越界"
        );
        ensure!(
            (1..=128).contains(&n)
                && mean.len() == n
                && sd.len() == n
                && b.len() == n
                && sd.iter().all(|x| x.is_finite() && *x >= 0.)
                && mean.iter().all(|x| x.is_finite())
                && self.columns.iter().collect::<BTreeSet<_>>().len() == n
                && self.columns.iter().all(|id| crate::domain::valid_id(id)),
            "价格特征或线性参数不匹配"
        );
        ensure!(
            self.trees.iter().all(
                |group| (1..=512).contains(&group.len()) && group.iter().all(|t| t.valid(n, 0))
            ),
            "价格树结构无效"
        );
        ensure!(
            self.ridge_cal
                .iter()
                .chain(&self.tree_cal)
                .all(|v| !v.is_empty() && v.len() <= 100000 && v.is_sorted()),
            "价格校准分布无效"
        );
        Ok(())
    }
    fn predict(&self, features: &Features) -> Result<[[f64; 6]; 2]> {
        let x = self
            .columns
            .iter()
            .map(|name| features.get(name).copied().unwrap_or(f32::NAN))
            .collect::<Vec<_>>();
        ensure!(x.iter().any(|v| v.is_finite()), "价格模型缺少输入");
        let (mean, sd, coef, bias) = &self.linear;
        let mut y = [0.; 6];
        for (i, c) in coef.iter().enumerate() {
            if !x[i].is_finite() {
                continue;
            }
            let z = f64::from(((x[i] - mean[i]) / sd[i].max(1e-6)).clamp(-4., 4.));
            for (v, k) in y.iter_mut().zip(c) {
                *v += z * k;
            }
        }
        for (v, b) in y.iter_mut().zip(bias) {
            *v += b;
        }
        // Preserve leaf summation order, including ties at empirical quantiles.
        let [a, b, c, d, e] = self
            .trees
            .each_ref()
            .map(|g| g.iter().fold(0., |v, t| v + t.predict(&x)));
        Ok([y, [a, b, a, c, d, e]])
    }
    pub fn score(&self, at: i64, side: i8, features: &Features) -> Result<f64> {
        ensure!(
            at >= self.cut && matches!(side, 1 | -1),
            "价格模型尚未生效或方向无效"
        );
        let raw = self.predict(features)?;
        Ok(combine(&raw, side, [&self.ridge_cal, &self.tree_cal]))
    }
}

fn combine(values: &[[f64; 6]; 2], side: i8, distributions: [&[Vec<f64>; 6]; 2]) -> f64 {
    let mut score = 0.;
    for (pred, dist) in values.iter().zip(distributions) {
        let rank = |i: usize| {
            let v = &dist[i];
            let left = v.partition_point(|x| *x < pred[i]);
            let right = v.partition_point(|x| *x <= pred[i]);
            (left + right) as f64 / v.len() as f64 - 1.
        };
        score += 0.25 * (f64::from(side) * (0..4).map(rank).sum::<f64>() * 0.25 + rank(5));
    }
    score
}

pub fn active(models: &[Ensemble], ts: i64) -> Result<&Ensemble> {
    let n = models.partition_point(|m| m.cut <= ts);
    models
        .get(n.checked_sub(1).context("当前时点没有已生效的价格模型")?)
        .context("找不到价格模型")
}

type Prediction = [[f64; 6]; 2];
/// Optional online quantile calibration. Only previous observations generated
/// by the same model are comparable. No outcome or future feature is read.
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Distribution {
    cut: i64,
    observations: std::collections::VecDeque<(i64, Prediction)>,
    values: [[Vec<f64>; 6]; 2],
    pub status: super::Status,
}
impl Distribution {
    pub fn refresh(&mut self, window: &super::Window, model: &Ensemble, at: i64) -> Result<()> {
        let (begin, cut) = window.bounds(at)?;
        ensure!(
            self.cut <= model.cut && self.status.cutoff <= cut && model.cut <= at,
            "价格校准时间倒退"
        );
        if self.cut != model.cut {
            self.cut = model.cut;
            self.observations.clear();
            self.values = Default::default();
            self.status.samples = 0;
            self.status.last_matured = 0;
        }
        while self.observations.front().is_some_and(|(t, _)| *t < begin) {
            self.observations.pop_front();
        }
        let n = self.observations.partition_point(|(t, _)| *t < cut);
        let last = if n == 0 {
            0
        } else {
            self.observations[n - 1].0
        };
        if self.status.samples != n || self.status.last_matured != last {
            for (k, group) in self.values.iter_mut().enumerate() {
                for (i, v) in group.iter_mut().enumerate() {
                    v.clear();
                    v.extend(self.observations.iter().take(n).map(|(_, row)| row[k][i]));
                    v.sort_unstable_by(f64::total_cmp);
                }
            }
            self.status.samples = n;
            self.status.last_matured = last;
            self.status.updates += 1;
        }
        self.status.cutoff = cut;
        Ok(())
    }
    pub fn sample(
        &mut self,
        window: &super::Window,
        model: &Ensemble,
        at: i64,
        side: i8,
        x: &Features,
    ) -> Result<f64> {
        self.refresh(window, model, at)?;
        ensure!(
            self.observations.back().is_none_or(|(t, _)| *t < at),
            "重复的价格评分时点"
        );
        let raw = model.predict(x)?;
        self.observations.push_back((at, raw));
        let distributions = if self.status.samples >= window.minimum {
            [&self.values[0], &self.values[1]]
        } else {
            [&model.ridge_cal, &model.tree_cal]
        };
        Ok(combine(&raw, side, distributions))
    }
}
impl Ensemble {
    pub fn status(&self) -> super::Status {
        super::Status {
            cutoff: self.cut,
            last_matured: self.cal_end.ceil() as i64,
            samples: self.ridge_cal[0].len(),
            updates: 1,
        }
    }
}
