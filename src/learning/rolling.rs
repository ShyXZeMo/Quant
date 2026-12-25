//! The model clock is the decision's UTC time. Labels become visible only
//! on a later observation. Rolling buffers can be checkpointed mid-horizon.
use super::{
    Frame,
    linear::{Example, Regression, lower_rank},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, Months, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    #[default]
    Monthly,
    Daily,
    Latest,
}
impl Cadence {
    pub fn cut(self, t: i64) -> Result<i64> {
        let day = t.div_euclid(86400) * 86400;
        Ok(match self {
            Self::Latest => t,
            Self::Daily => day,
            Self::Monthly => month_start(day)?,
        })
    }
}
pub fn month_start(t: i64) -> Result<i64> {
    let date =
        DateTime::<Utc>::from_timestamp(t.div_euclid(86400) * 86400, 0).context("校准日期越界")?;
    Ok(date.timestamp() - i64::from(date.day0()) * 86400)
}
pub fn prior_months(t: i64, n: u32) -> Result<i64> {
    Ok(DateTime::<Utc>::from_timestamp(t, 0)
        .and_then(|v| v.checked_sub_months(Months::new(n)))
        .context("校准窗口日期越界")?
        .timestamp())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub months: u32,
    pub minimum: usize,
    #[serde(default)]
    pub cadence: Cadence,
}
impl Window {
    pub fn bounds(&self, t: i64) -> Result<(i64, i64)> {
        let end = self.cadence.cut(t)?;
        Ok((prior_months(end, self.months)?, end))
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=120).contains(&self.months) && (1..=250000).contains(&self.minimum),
            "校准窗口须为 1–120 个月，最少样本须在 1–250000 之间"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fit {
    pub window: Window,
    pub penalty: f64,
}
impl Fit {
    pub fn validate(&self) -> Result<()> {
        self.window.validate()?;
        ensure!((1e-6..=100.).contains(&self.penalty), "正则化参数越界");
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Direction {
    pub fit: Fit,
    pub warmup_months: u32,
    pub horizons_hours: Vec<u32>,
    pub max_delay_secs: u32,
    pub max_open_delay_secs: u32,
    pub discard_month_crossings: bool,
}
impl Direction {
    pub fn validate(&self) -> Result<()> {
        self.fit.validate()?;
        ensure!(
            self.warmup_months <= self.fit.window.months
                && (1..=8).contains(&self.horizons_hours.len())
                && self.horizons_hours.windows(2).all(|a| a[1] > a[0])
                && self.horizons_hours.iter().all(|x| (1..=720).contains(x))
                && self.max_delay_secs <= 3600
                && self.max_open_delay_secs <= 3600,
            "方向校准的标签窗口、预热月数或延迟无效"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pending {
    at: i64,
    price: f64,
    side: i8,
    atr: f64,
    x: [f64; 20],
    index: usize,
    accumulated: f64,
    opened: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Label {
    at: i64,
    matured: i64,
    x: [f64; 20],
    target: f64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Status {
    pub cutoff: i64,
    pub last_matured: i64,
    pub samples: usize,
    pub updates: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ranking {
    pending: VecDeque<Pending>,
    valid: VecDeque<Label>,
    pub model: Option<Regression>,
    pub status: Status,
    distribution: Vec<f64>,
    last: Option<i64>,
    first_month: Option<i64>,
}

impl Ranking {
    pub(super) fn discontinuity(&mut self) {
        self.pending.clear();
    }
    /// Consume exactly one new closed observation. No future price lookup.
    pub fn observe(
        &mut self,
        cfg: &Direction,
        at: i64,
        first: f64,
        close: f64,
        step: i64,
    ) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut failed = None;
        self.pending.retain_mut(|row| {
            if at <= row.at {
                return true;
            }
            if !row.opened {
                if at - step != row.at
                    || first < row.at as f64
                    || first > row.at as f64 + f64::from(cfg.max_open_delay_secs)
                {
                    return false;
                }
                row.opened = true;
            }
            let hours = cfg.horizons_hours[row.index];
            let due = row.at + i64::from(hours) * 3600;
            if at < due {
                return true;
            }
            if at > due + i64::from(cfg.max_delay_secs) {
                return false;
            }
            let movement = f64::from(row.side) * (close - row.price)
                / (row.atr * (4. * f64::from(hours)).sqrt());
            row.accumulated += movement.clamp(-3., 3.) / cfg.horizons_hours.len() as f64;
            row.index += 1;
            if row.index < cfg.horizons_hours.len() {
                return true;
            }
            if cfg.discard_month_crossings {
                match month_start(at) {
                    Ok(start) if row.at < start => return false,
                    Err(e) => {
                        failed = Some(e);
                        return false;
                    }
                    _ => (),
                }
            }
            self.valid.push_back(Label {
                at: row.at,
                matured: at,
                x: row.x,
                target: row.accumulated,
            });
            false
        });
        if let Some(e) = failed {
            return Err(e);
        }
        Ok(())
    }
    pub fn refresh(&mut self, cfg: &Direction, now: i64) -> Result<()> {
        let (begin, cut) = cfg.fit.window.bounds(now)?;
        if self.status.cutoff == cut && self.status.updates > 0 {
            return Ok(());
        }
        ensure!(
            cut >= self.status.cutoff,
            "不能使用较晚的校准状态回放早期行情"
        );
        let mut changed = false;
        while self.valid.front().is_some_and(|row| row.at < begin) {
            self.valid.pop_front();
            changed = true;
        }
        let n = self.valid.partition_point(|r| r.matured < cut);
        let last_matured = if n == 0 { 0 } else { self.valid[n - 1].matured };
        let warm = self
            .first_month
            .is_some_and(|m| prior_months(cut, cfg.warmup_months).is_ok_and(|start| m <= start));
        let ready = n >= cfg.fit.window.minimum && warm;
        let reuse = !changed
            && self.status.updates > 0
            && self.status.samples == n
            && self.status.last_matured == last_matured
            && self.model.is_some() == ready;
        self.status.cutoff = cut;
        if reuse {
            return Ok(());
        }
        self.status = Status {
            cutoff: cut,
            last_matured,
            samples: n,
            updates: self.status.updates + 1,
        };
        self.distribution.clear();
        self.model = None;
        if ready {
            let train = self
                .valid
                .iter()
                .take(n)
                .map(|row| Example {
                    values: &row.x,
                    outcome: row.target,
                    weight: 1.,
                })
                .collect::<Vec<_>>();
            let fit = Regression::fit(&train, false, cfg.fit.penalty)?;
            self.distribution
                .extend(train.iter().map(|e| fit.score(e.values)));
            self.distribution.sort_unstable_by(f64::total_cmp);
            self.model = Some(fit);
        }
        Ok(())
    }
    fn rank(&self, x: &[f64]) -> f64 {
        self.model
            .as_ref()
            .map_or(0.5, |model| lower_rank(&self.distribution, model.score(x)))
    }
    /// A forming quote can use the committed model without contributing a label.
    pub(crate) fn preview(&self, frame: &Frame, at: i64, price: f64, side: i8) -> Result<f64> {
        ensure!(
            at >= self.status.cutoff
                && frame.ts <= at
                && frame.directional_atr() > 0.
                && matches!(side, 1 | -1),
            "盘中方向特征尚不可用"
        );
        let x = frame.vector(at, price, f64::from(side));
        ensure!(x.iter().all(|v| v.is_finite()), "盘中方向特征无效");
        Ok(self.rank(&x))
    }
    pub fn sample(
        &mut self,
        cfg: &Direction,
        frame: &Frame,
        at: i64,
        price: f64,
        side: i8,
    ) -> Result<f64> {
        ensure!(
            self.last.is_none_or(|t| at > t)
                && frame.ts <= at
                && frame.directional_atr() > 0.
                && matches!(side, 1 | -1)
                && price > 0.
                && price.is_finite(),
            "方向样本重复、时间倒退或特征尚未就绪"
        );
        self.first_month.get_or_insert(month_start(at)?);
        self.refresh(cfg, at)?;
        let x = frame.vector(at, price, f64::from(side));
        ensure!(x.iter().all(|v| v.is_finite()), "方向特征无效");
        let value = self.rank(&x);
        self.last = Some(at);
        self.pending.push_back(Pending {
            at,
            price,
            side,
            atr: frame.directional_atr(),
            x,
            index: 0,
            accumulated: 0.,
            opened: false,
        });
        Ok(value)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Percentile {
    samples: VecDeque<(i64, f64)>,
    sorted: Vec<f64>,
    pub status: Status,
}
impl Percentile {
    pub fn refresh(&mut self, cfg: &Window, at: i64) -> Result<()> {
        let (start, cut) = cfg.bounds(at)?;
        if self.status.cutoff == cut && self.status.updates > 0 {
            return Ok(());
        }
        ensure!(cut >= self.status.cutoff, "不能倒用校准结果");
        while self.samples.front().is_some_and(|r| r.0 < start) {
            self.samples.pop_front();
        }
        let n = self.samples.partition_point(|r| r.0 < cut);
        let last_matured = if n > 0 { self.samples[n - 1].0 } else { 0 };
        if self.status.updates == 0
            || n != self.status.samples
            || last_matured != self.status.last_matured
        {
            self.sorted.clear();
            self.sorted.extend(self.samples.iter().take(n).map(|r| r.1));
            self.sorted.sort_unstable_by(f64::total_cmp);
            self.status = Status {
                cutoff: cut,
                last_matured,
                samples: n,
                updates: self.status.updates + 1,
            };
        }
        self.status.cutoff = cut;
        Ok(())
    }
    pub fn sample(&mut self, cfg: &Window, at: i64, value: f64) -> Result<f64> {
        ensure!(
            value.is_finite() && self.samples.back().is_none_or(|row| row.0 < at),
            "分位样本无效或重复"
        );
        self.refresh(cfg, at)?;
        self.samples.push_back((at, value));
        Ok(self.preview(cfg, value))
    }
    pub(crate) fn preview(&self, cfg: &Window, value: f64) -> f64 {
        if self.sorted.len() >= cfg.minimum {
            lower_rank(&self.sorted, value)
        } else {
            0.5
        }
    }
}
