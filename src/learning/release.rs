//! Translate independent path decisions to cumulative reductions. The
//! reference, the planned position and actual fills use distinct lot counts.
use super::book::{Holding, Management};
use crate::strategy::program::{Program, Rule};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub volatility: f64,
    pub minimum_secs: u32,
    pub fraction: f64,
    pub lock: f64,
    pub maximum_lock: f64,
    pub buffer_bps: f64,
    pub giveback: f64,
    pub expiry_secs: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ladder {
    pub levels: Vec<[f64; 2]>,
    pub buffer: f64,
    pub budget: f64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Distribution {
    pub price_buffer_bps: f64,
    pub sizing: Vec<Rule>,
    pub memory: Vec<String>,
    pub protection: Vec<Rule>,
    pub ladder: Option<Ladder>,
    pub extension: Option<Extension>,
}

pub const START: &[&str] = &[
    "price",
    "mark",
    "side",
    "volatility",
    "atr",
    "growth",
    "adx",
    "warning",
    "reversed",
];
pub const PATH: &[&str] = &[
    "now", "age", "side", "period", "gain", "peak", "net", "scale", "sold", "front", "step",
];
pub const OUTPUTS: &[&str] = &["close", "reduce", "advance"];
pub struct Manager {
    pub policy: Distribution,
    sizing: Program,
    protection: Program,
    pub price: bool,
    pub recovery: bool,
}
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(crate) struct Levels {
    pub(crate) level: usize,
    used: f64,
}
impl Levels {
    pub(crate) fn climb(
        &mut self,
        ladder: &Ladder,
        lots: u64,
        mut prior: f64,
        reference: f64,
        prop: f64,
        parts: &mut Vec<u64>,
    ) {
        while let Some(&[level, target]) = ladder.levels.get(self.level) {
            if reference < level {
                break;
            }
            let cost = (ladder.buffer - prop).max(0.);
            let mut request = target - prior;
            if cost > 1e-9 {
                request = request.min((ladder.budget - self.used) / cost);
            }
            let units = (lots as f64 * request.max(0.) + 1e-9).floor() as u64;
            if units > 0 {
                parts.push(units);
            }
            prior += units as f64 / lots as f64;
            self.used += units as f64 * cost / lots as f64;
            self.level += 1;
        }
    }
}
impl Distribution {
    pub(crate) fn programs(
        &self,
        price: bool,
        recovery: bool,
        screen: &super::screen::Screen,
    ) -> Result<(Program, Program)> {
        if let Some(l) = &self.ladder {
            let mut prev = [-10000., 0.];
            ensure!(
                (1..=16).contains(&l.levels.len())
                    && l.buffer.abs() <= 100.
                    && (0.0..=100.).contains(&l.budget),
                "减仓档位或预算无效"
            );
            for level in &l.levels {
                ensure!(
                    level[0] > prev[0]
                        && level[1] > prev[1]
                        && level[1] <= 1.
                        && level[0].abs() <= 1000.,
                    "减仓档位和累计占比需要逐级递增"
                );
                prev = *level;
            }
        }
        let mut fields = START.to_vec();
        if price {
            fields.push("score");
        }
        if screen.direction.is_some() {
            fields.push("rank");
        }
        if screen.basis.is_some() {
            fields.push("percentile");
        }
        let mut path = PATH.to_vec();
        if recovery {
            path.extend(["checkpoint", "failure"]);
        }
        ensure!(
            self.ladder.is_some()
                || !self
                    .protection
                    .iter()
                    .any(|rule| rule.set.contains_key("advance")),
            "推进保护档需要启用分级减仓"
        );
        Ok((
            Program::compile(&fields, &["fraction", "net_bps"], &[], &self.sizing)?,
            Program::compile(&path, OUTPUTS, &self.memory, &self.protection)?,
        ))
    }

    pub fn compile(
        &self,
        price: bool,
        recovery: bool,
        screen: &super::screen::Screen,
    ) -> Result<Manager> {
        ensure!(
            (0.0..=5000.).contains(&self.price_buffer_bps),
            "预估价格缓冲越界"
        );
        if let Some(v) = &self.extension {
            ensure!(
                (0.0..=1000.).contains(&v.volatility)
                    && (1..=2592000).contains(&v.expiry_secs)
                    && (0.0..=1.).contains(&v.fraction)
                    && (0.0..=1.).contains(&v.lock)
                    && (v.lock..=1.).contains(&v.maximum_lock)
                    && (0.0..=10000.).contains(&v.buffer_bps)
                    && (0.0..=100.).contains(&v.giveback),
                "延后退出条件或比例越界"
            );
        }
        let (sizing, protection) = self.programs(price, recovery, screen)?;
        Ok(Manager {
            policy: self.clone(),
            price,
            recovery,
            sizing,
            protection,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Tail {
    peak: f64,
    entry: f64,
    flow: f64,
    gain: f64,
    locked: f64,
    until: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Reduction {
    pub at: f64,
    pub cumulative: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Projection {
    pub lane: usize,
    pub order: super::book::Admission,
    pub start: f64,
    pub entry: f64,
    pub stop: f64,
    pub units: u64,
    pub releases: Vec<Reduction>,
    reference: u64,
    fraction: f64,
    sold: u64,
    proceeds: f64,
    peak: f64,
    first_trim: f64,
    trim_net: f64,
    #[serde(flatten)]
    progress: Levels,

    harvest: bool,
    goal: f64,
    tail: Option<Tail>,
    memory: Vec<f64>,
}
pub(crate) fn allocation(
    sizing: &Program,
    price: bool,
    a: &super::book::Admission,
) -> Result<(f64, f64)> {
    let f = a.pulse.frame;
    let mut input = vec![
        a.price,
        a.mark,
        f64::from(a.side),
        a.pulse.volatility(),
        f.atr,
        f.growth,
        f.adx,
        f64::from(a.warning),
        f64::from(a.side != a.pulse.side),
    ];
    if price {
        input.push(a.score);
    }
    input.extend(a.pulse.rank);
    input.extend(a.pulse.percentile);
    let mut slots = sizing.blank();
    slots[input.len()] = 1.;
    let out = sizing.evaluate(&input, &mut slots)?;
    let (fraction, goal) = (out[0], out[1]);
    ensure!(
        (0.0..=1.).contains(&fraction) && (0.0..=10000.).contains(&goal),
        "分配比例或净收益目标越界"
    );
    Ok((fraction, goal))
}
impl Projection {
    /// A tail which began after the cutoff cannot inherit an older fee.
    pub(crate) fn adjust_tail_basis(&mut self, was_tail: Option<f64>, delta: f64) {
        if was_tail != Some(self.start)
            && let Some(tail) = &mut self.tail
        {
            tail.flow += delta;
        }
    }
    pub fn new(p: &Holding, lane: usize, m: &Management, cfg: &Manager) -> Result<Option<Self>> {
        let a = p.order;
        let (fraction, goal) = allocation(&cfg.sizing, cfg.price, &a)?;
        let price = a.price.max(a.mark) * (1. + cfg.policy.price_buffer_bps * 0.0001);
        let units = (m.lots(m.policy.notional / price) as f64 * fraction + 1e-8).floor() as u64;
        if units == 0 {
            return Ok(None);
        }
        Ok(Some(Self {
            lane,
            order: a,
            start: p.start,
            entry: p.entry,
            stop: p.stop,
            units,
            releases: Vec::new(),
            reference: p.lots,
            fraction: 0.,
            sold: 0,
            proceeds: 0.,
            peak: 0.,
            first_trim: 0.,
            trim_net: 0.,
            progress: Levels::default(),

            harvest: false,
            goal,
            tail: None,
            memory: cfg.protection.blank(),
        }))
    }
    pub fn done(&self) -> bool {
        self.sold == self.units
    }
    pub fn has_tail(&self) -> bool {
        self.tail.is_some()
    }
    fn side(&self) -> f64 {
        f64::from(self.order.side)
    }
    fn release(&mut self, t: f64, total: u64) {
        let cumulative = total.min(self.units);
        if cumulative > self.sold {
            self.releases.push(Reduction {
                at: t,
                cumulative: cumulative as i64,
            });
            self.sold = cumulative;
        }
    }
    pub fn finish(&mut self, at: f64) {
        self.release(at, self.units);
    }
    fn part(&mut self, t: f64, lots: u64, net: f64) {
        self.fraction += lots as f64 / self.reference as f64;
        let total = (self.fraction * self.units as f64 + 1e-8).floor() as u64;
        if total > self.sold {
            self.proceeds += net * (total - self.sold) as f64;
        }
        self.release(t, total);
    }
    fn gain(&self, m: &Management, price: f64, flow: f64) -> f64 {
        100. * (self.side() * (price - self.entry - flow) - m.fee() * (price + self.entry))
            / self.entry
    }
    fn total(&self, prop: f64) -> f64 {
        self.proceeds + (self.units - self.sold) as f64 * prop
    }

    pub fn mark(&mut self, t: f64, price: f64) {
        if self.has_tail() && self.side() * (price - self.stop) <= 0. {
            self.finish(t);
        }
    }
    pub fn follow(&mut self, cfg: &Manager, m: &Management, t: f64, mid: f64, flow: f64) {
        let d = self.side();
        let Some(tail) = &mut self.tail else {
            return;
        };
        let Some(v) = &cfg.policy.extension else {
            return;
        };
        tail.peak = tail.peak.max(d * mid);
        let gain = tail.gain
            + (self.units - self.sold) as f64
                * m.lot
                * ((m.fill(mid, -d) - tail.entry) * (d - m.fee()) - d * (flow - tail.flow));
        if t >= tail.until
            || gain <= tail.locked
            || tail.peak - d * mid >= self.entry * 0.01 * v.giveback
        {
            self.finish(t);
        }
    }
    pub fn close(&mut self, cfg: &Manager, m: &Management, p: &Holding, mid: f64, flow: f64) {
        if let Some(v) = &cfg.policy.extension
            && p.reason == 1
            && self.order.pulse.volatility() >= v.volatility
            && p.end - self.start >= f64::from(v.minimum_secs)
        {
            let gain = self.total(self.gain(m, p.exit, p.carry)) * m.lot * self.entry / 100.;
            let keep = ((self.units - self.sold) as f64 * v.fraction + 1e-8).floor() as u64;
            if gain > 0. && keep > 0 {
                let locked = (v.maximum_lock * gain)
                    .min(gain * v.lock + v.buffer_bps * 0.0001 * keep as f64 * m.lot * p.exit);
                self.tail = Some(Tail {
                    peak: self.side() * mid,
                    entry: p.exit,
                    flow,
                    gain,
                    locked,
                    until: p.end + f64::from(v.expiry_secs),
                });
                self.release(p.end, self.units - keep);
                return;
            }
        }
        self.finish(p.end);
    }
    pub fn on_quote(
        &mut self,
        cfg: &Manager,
        m: &Management,
        p: &Holding,
        t: f64,
        mid: f64,
        probability: Option<f64>,
    ) -> Result<()> {
        if t <= p.start || self.done() {
            return Ok(());
        }
        let d = self.side();
        let prop = self.gain(m, m.fill(mid, -d), p.carry);
        let gain = 100. * d * (mid * (1. - d * m.half()) - p.entry) / p.entry;
        self.peak = self.peak.max(gain);
        let mut parts = Vec::new();
        let prior = self.first_trim;
        if self.first_trim == 0. && p.trimmed > 0 {
            self.first_trim = p.trimmed as f64 / p.lots as f64;
            self.trim_net = prop;
            parts.push(p.trimmed);
            self.fraction += self.first_trim;
        }
        let net = prop + self.first_trim * (self.trim_net - prop);
        let mut input = [
            t,
            t - p.start,
            d,
            m.period as f64,
            gain,
            self.peak,
            net,
            p.events[3],
            self.fraction - self.first_trim,
            self.first_trim,
            self.progress.level as f64,
            0.,
            0.,
        ];
        if let Some(value) = probability {
            input[11] = 1.;
            input[12] = value;
        }
        let n = if cfg.recovery { 13 } else { 11 };
        self.memory[n..n + OUTPUTS.len()].fill(0.);
        let out = cfg.protection.evaluate(&input[..n], &mut self.memory)?;
        let (close, part, advance) = (out[0] != 0., out[1], out[2] != 0.);
        ensure!((0.0..=1.).contains(&part), "动态减仓占比超出范围");
        if !close {
            if advance && let Some(ladder) = &cfg.policy.ladder {
                self.progress.climb(
                    ladder,
                    self.reference,
                    self.fraction - self.first_trim,
                    net,
                    prop,
                    &mut parts,
                );
            }
            if part > 0. {
                parts.push((self.reference as f64 * part + 1e-8).floor() as u64);
            }
        }
        // Simultaneous partial fills at the same price use ascending lot order.
        // Project the cumulative quantity only after establishing this order.
        self.fraction -= self.first_trim - prior;
        parts.sort_unstable();
        for amount in parts {
            self.part(t, amount, prop);
        }
        if close {
            self.finish(t);
            return Ok(());
        }
        if self.harvest {
            self.finish(t);
        }
        if self.goal > 0. && self.total(prop) * 100. >= self.goal * self.units as f64 {
            self.harvest = true;
        }
        Ok(())
    }
}
