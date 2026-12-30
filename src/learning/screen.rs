//! Independent calibration and entry stages. The recipe decides whether to
//! veto, reverse, enter immediately or wait for a retracement.
use super::{Direction, Frame, Percentile, Ranking, Relative, Window};
use crate::strategy::program::{Program, Rule};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Screen {
    pub direction: Option<Direction>,
    pub basis: Option<Window>,
    pub reference: Option<String>,
    pub rules: Vec<Rule>,
}
pub const CORE: &[&str] = &[
    "price",
    "atr",
    "volatility",
    "bias",
    "adx",
    "growth",
    "channel",
    "raw",
    "period",
    "remaining",
];
pub const OUTPUTS: &[&str] = &["side", "allow", "depth", "wait", "replace"];
#[derive(Debug)]
pub struct Filter {
    program: Program,
    pub config: Screen,
}
impl Screen {
    pub fn compile(&self, symbol: &str) -> Result<Filter> {
        if let Some(c) = &self.direction {
            c.validate()?;
        }
        if let Some(c) = &self.basis {
            c.validate()?;
            ensure!(self.reference.is_some(), "基差分位需要参照合约");
        }
        if let Some(s) = &self.reference {
            ensure!(
                crate::domain::valid_id(s) && s != symbol,
                "参照合约无效或与交易合约相同"
            );
        }
        let mut names = CORE.to_vec();
        if self.direction.is_some() {
            names.push("rank");
        }
        if self.basis.is_some() {
            names.push("percentile");
        }
        if self.reference.is_some() {
            names.extend(["reference_return", "relative_return"]);
        }
        Ok(Filter {
            program: Program::compile(&names, OUTPUTS, &[], &self.rules)?,
            config: self.clone(),
        })
    }
}

#[derive(Clone, Debug, Copy, Serialize, Deserialize)]
pub struct Impulse {
    pub at: i64,
    pub raw: i8,
    pub side: i8,
    pub price: f64,
    pub frame: Frame,
    pub rank: Option<f64>,
    pub percentile: Option<f64>,
}
impl Impulse {
    pub fn volatility(&self) -> f64 {
        100. * self.frame.atr / self.price
    }
}
#[derive(Clone, Debug, Copy, Serialize, Deserialize)]
struct Waiting {
    pulse: Impulse,
    depth: f64,
    expires: i64,
    replace: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Screening {
    pub direction: Ranking,
    pub basis: Percentile,
    pending: Option<Waiting>,
}
impl Screening {
    pub(crate) fn discard_pending(&mut self) {
        self.pending = None;
    }
    pub(super) fn discontinuity(&mut self) {
        self.direction.discontinuity();
        self.pending = None;
    }
    pub fn observe(
        &mut self,
        cfg: &Screen,
        at: i64,
        first: f64,
        quote: f64,
        step: i64,
    ) -> Result<()> {
        if let Some(dir) = &cfg.direction {
            self.direction.observe(dir, at, first, quote, step)?;
        }
        Ok(())
    }
    pub fn refresh(&mut self, cfg: &Screen, at: i64) -> Result<()> {
        if let Some(dir) = &cfg.direction {
            self.direction.refresh(dir, at)?;
        }
        if let Some(basis) = &cfg.basis {
            self.basis.refresh(basis, at)?;
        }
        Ok(())
    }
    pub fn submit(
        &mut self,
        filter: &Filter,
        pulse: Impulse,
        period: i64,
        cross: Option<Relative>,
    ) -> Result<Impulse> {
        let pulse = self.measure(&filter.config, pulse, cross, true)?;
        self.route(filter, pulse, period, cross)
    }
    pub(crate) fn measure(
        &mut self,
        cfg: &Screen,
        mut pulse: Impulse,
        cross: Option<Relative>,
        record: bool,
    ) -> Result<Impulse> {
        if let Some(dir) = &cfg.direction {
            pulse.rank = Some(if record {
                self.direction
                    .sample(dir, &pulse.frame, pulse.at, pulse.price, pulse.raw)?
            } else {
                self.direction
                    .preview(&pulse.frame, pulse.at, pulse.price, pulse.raw)?
            });
        }
        if let Some(c) = &cfg.basis {
            let spread = cross.context("缺少基差快照")?.spread * f64::from(pulse.raw);
            pulse.percentile = Some(if record {
                self.basis.sample(c, pulse.at, spread)?
            } else {
                self.basis.preview(c, spread)
            });
        }
        Ok(pulse)
    }
    /// Apply a second set of rules to an already observed event, without
    /// counting its features or future label a second time.
    pub(crate) fn route(
        &mut self,
        filter: &Filter,
        mut pulse: Impulse,
        period: i64,
        cross: Option<Relative>,
    ) -> Result<Impulse> {
        let cfg = &filter.config;
        let f = &pulse.frame;
        let at = pulse.at;
        let raw = f64::from(pulse.raw);
        let mut input = vec![
            pulse.price,
            f.atr,
            pulse.volatility(),
            f.bias,
            f.adx,
            f.growth,
            f.channel,
            raw,
            period as f64,
            (period - at % period) as f64,
        ];
        if cfg.direction.is_some() {
            input.push(pulse.rank.context("缺少方向分位")?);
        }
        if cfg.basis.is_some() {
            input.push(pulse.percentile.context("缺少基差分位")?);
        }
        if cfg.reference.is_some() {
            let r = cross.context("缺少同一时点的参照行情")?;
            input.extend([r.reference_return, r.relative_return]);
        }
        let mut slots = filter.program.blank();
        slots[input.len()] = raw;
        slots[input.len() + 1] = 1.;
        let values = filter.program.evaluate(&input, &mut slots)?;
        let side = values[0];
        ensure!(
            side.abs() == 1.
                && (0.0..=1000.).contains(&values[2])
                && (0.0..=2592000.).contains(&values[3]),
            "方向、回踩深度或等待秒数越界"
        );
        pulse.side = side as i8;
        if self.pending.is_some_and(|p| p.replace || at >= p.expires) {
            self.pending = None;
        }
        if values[1] != 0. && self.pending.is_none() {
            self.pending = Some(Waiting {
                pulse,
                depth: values[2],
                expires: at + (values[3] as i64).max(1),
                replace: values[4] != 0.,
            });
        }
        Ok(pulse)
    }
    pub fn take(&mut self, at: i64, quote: f64) -> Option<Impulse> {
        let wait = self.pending?;
        let p = wait.pulse;
        if at >= wait.expires {
            self.pending = None;
            return None;
        }
        if wait.depth == 0. || f64::from(p.side) * (p.price - quote) / p.frame.atr >= wait.depth {
            self.pending = None;
            Some(p)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub timeout: u32,
    pub range_multiple: f64,
    pub growth: f64,
    pub volume_multiple: f64,
    pub impulse_atr: f64,
    pub retreat_atr: f64,
    pub hold_secs: u32,
    pub max_basis: f64,
    pub lanes: usize,
}
impl Confirmation {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=86400).contains(&self.timeout)
                && self.hold_secs <= self.timeout
                && (1..=16).contains(&self.lanes)
                && [
                    self.range_multiple,
                    self.growth,
                    self.volume_multiple,
                    self.impulse_atr,
                    self.retreat_atr
                ]
                .iter()
                .all(|x| (0.0..=1000.).contains(x))
                && (0.0..=1.).contains(&self.max_basis),
            "等待确认的时长、阈值或并发数量无效"
        );
        Ok(())
    }
    pub fn warn(&self, recent: &[[f64; 6]], at: i64, p: &Impulse) -> bool {
        let end = recent.partition_point(|row| row[0] <= at as f64);
        if end < 21 {
            return false;
        }
        let b = &recent[end - 21..end];
        let last = b[20];
        if last[0] <= (at - 300) as f64 || last[0] - b[0][0] != 6000. {
            return false;
        }
        let width = (last[2] - last[3]).max(0.01);
        let baseline = b[..20].iter().map(|k| k[2] - k[3]).sum::<f64>() / 20.;
        let wide =
            width / baseline.max(0.01) >= self.range_multiple && p.frame.growth >= self.growth;
        let high = |k: &[f64; 6]| if p.side > 0 { k[2] } else { -k[3] };
        let prior = b[6..18].iter().map(high).fold(f64::NEG_INFINITY, f64::max);
        let top = b[18..].iter().map(high).fold(f64::NEG_INFINITY, f64::max);
        let volume = b[..20].iter().map(|k| k[5]).sum::<f64>() / 20.;
        wide || (top > prior
            && f64::from(p.side) * last[4] < prior
            && last[5] / volume.max(1e-12) >= self.volume_multiple)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Watch {
    pub at: i64,
    pub quote: f64,
    pub pulse: Impulse,
    pub score: f64,
    pub reached: i64,
    pub choice: i8,
}
impl Watch {
    pub fn update(
        &mut self,
        cfg: &Confirmation,
        now: i64,
        quote: f64,
        mark: f64,
        fresh: bool,
    ) -> Option<i8> {
        if now <= self.at {
            return None;
        }
        let expired = fresh || now >= self.at + i64::from(cfg.timeout);
        let delta = quote - self.quote;
        if self.choice == 0 && !expired {
            if delta.abs() < cfg.impulse_atr * self.pulse.frame.atr {
                return None;
            }
            self.choice = if delta > 0. { 1 } else { -1 };
            self.reached = now;
        }
        if self.choice != 0
            && !expired
            && now < self.reached + i64::from(cfg.hold_secs)
            && f64::from(self.choice) * delta > cfg.retreat_atr * self.pulse.frame.atr
        {
            return None;
        }
        Some(
            if self.choice == 0 || (mark / quote - 1.).abs() >= cfg.max_basis {
                self.pulse.side
            } else {
                self.choice
            },
        )
    }
}
