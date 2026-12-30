//! Independent admission and management references. These carry no orders,
//! balance authority or platform access. Only timestamped decisions leave them.
use super::{Frame, screen::Impulse};
use crate::{
    config::Simulation,
    strategy::program::{Program, Rule},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub notional: f64,
    pub accounting: Simulation,
    pub leverage: u16,
    pub capacity: f64,
    pub stop_atr: f64,
    pub stop_band: [f64; 2],
    pub take_atr: f64,
    pub take_band: [f64; 2],
    pub cooldown: u32,
    pub loss_limit: u32,
    pub require_free: bool,
    pub memory: Vec<String>,
    pub target: Vec<Rule>,
    pub candle: Vec<Rule>,
    pub quote: Vec<Rule>,
}

pub const INPUTS: &[&str] = &[
    "now",
    "age",
    "side",
    "entry",
    "mid",
    "quote",
    "gain",
    "stop",
    "risk",
    "goal",
    "origin",
    "atr",
    "bias",
    "momentum",
    "change",
    "location",
    "activity",
    "adx",
    "growth",
    "dmi",
    "channel",
    "fee",
    "slip",
    "carry",
    "last_signal",
    "trimmed",
    "tick",
    "period",
];
pub const ACTIONS: &[&str] = &["target", "close", "reduce", "alarm", "guard", "scale"];

pub struct Management {
    pub policy: Reference,
    pub lot: f64,
    pub tick: f64,
    pub period: i64,
    base: Program,
    candle: Program,
    quote: Program,
}
impl Reference {
    pub fn compile(&self, lot: f64, tick: f64, period: i64) -> Result<Management> {
        self.accounting.validate()?;
        ensure!(
            self.notional > 0.
                && self.notional <= 1e12
                && self.leverage > 0
                && self.capacity > 0.
                && self.capacity <= 1.
                && self.loss_limit <= 10000
                && self.cooldown <= 86400
                && [self.stop_atr, self.take_atr]
                    .iter()
                    .all(|v| (0.0..=500.).contains(v))
                && [self.stop_band, self.take_band]
                    .iter()
                    .all(|[x, y]| *x > 0. && *y >= *x && *y < 1.)
                && tick > 0.
                && lot > 0.
                && period > 0,
            "持仓参照的规模、间隔或出场区间无效"
        );
        Ok(Management {
            policy: self.clone(),
            lot,
            tick,
            period,
            base: Program::compile(INPUTS, ACTIONS, &self.memory, &self.target)?,
            candle: Program::compile(INPUTS, ACTIONS, &self.memory, &self.candle)?,
            quote: Program::compile(INPUTS, ACTIONS, &self.memory, &self.quote)?,
        })
    }
}
impl Management {
    pub fn round(&self, price: f64, side: f64) -> f64 {
        let units = price * (1. / self.tick);
        self.tick
            * if side > 0. {
                (units - 1e-8).ceil()
            } else {
                (units + 1e-8).floor()
            }
    }
    pub fn fee(&self) -> f64 {
        self.policy.accounting.fee()
    }
    pub fn half(&self) -> f64 {
        self.policy.accounting.spread_bps / 20000.
    }
    pub fn slip(&self) -> f64 {
        self.policy.accounting.slippage_bps / 10000.
    }
    pub fn fill(&self, mid: f64, d: f64) -> f64 {
        self.round(mid * (1. + d * self.half()) * (1. + d * self.slip()), d)
    }
    pub fn lots(&self, size: f64) -> u64 {
        (size / self.lot + 1e-9).floor() as u64
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Admission {
    pub pulse: Impulse,
    /// Exact formation time. Older confirmed admissions use whole seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<f64>,
    pub side: i8,
    pub at: i64,
    pub price: f64,
    pub mark: f64,
    pub warning: bool,
    pub score: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Holding {
    pub order: Admission,
    pub start: f64,
    pub entry: f64,
    pub stop: f64,
    pub goal: f64,
    pub target: f64,
    pub lots: u64,
    pub carry: f64,
    pub paid: f64,
    pub trimmed: u64,
    pub trim_price: f64,
    pub events: [f64; 4],
    pub end: f64,
    pub exit: f64,
    pub reason: u32,
    pub net: f64,
    memory: Vec<f64>,
}
impl Holding {
    pub fn side(&self) -> f64 {
        f64::from(self.order.side)
    }
    pub fn remaining(&self, cfg: &Management) -> f64 {
        (self.lots - self.trimmed) as f64 * cfg.lot
    }
    pub fn net_at(&self, cfg: &Management, at: f64, exit: f64) -> f64 {
        let sold = if self.events[0] <= at {
            self.trimmed as f64 * cfg.lot
        } else {
            0.
        };
        let qty = self.lots as f64 * cfg.lot;
        let proceeds = sold * self.trim_price + (qty - sold) * exit;
        let basis = self.entry * qty;
        self.side() * (proceeds - basis) - cfg.fee() * (proceeds + basis) - self.paid
    }
    pub fn exposure(&self) -> super::recovery::Exposure {
        super::recovery::Exposure {
            entry: self.entry,
            side: self.order.side,
            stop: self.stop,
            start: self.start,
            atr: self.order.pulse.frame.atr,
            events: self.events,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Lane {
    active: Option<Holding>,
    settled: f64,
    free_at: f64,
    last_day: i64,
    streak: u32,
    paused: Option<i64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Books {
    gate: Lane,
    managed: Lane,
}

#[derive(Clone, Copy)]
pub struct Point<'a> {
    pub at: f64,
    pub mid: f64,
    pub last_signal: i64,
    pub frame: &'a Frame,
}
impl Lane {
    fn open(&mut self, m: &Management, a: Admission, first: f64, price: f64, mark: f64) -> bool {
        let cfg = &m.policy;
        if self.active.is_some()
            || first < self.free_at
            || self.paused == Some(first as i64 / 86400)
        {
            return false;
        }
        let d = f64::from(a.side);
        let entry = m.fill(price, d);
        let atr = a.pulse.frame.atr;
        let dist =
            |multiple: f64, [lo, hi]: [f64; 2]| (atr * multiple).clamp(entry * lo, entry * hi);
        let stop = m.round(entry - d * dist(cfg.stop_atr, cfg.stop_band), d);
        let goal = dist(cfg.take_atr, cfg.take_band);
        let lots = m.lots(cfg.notional / entry);
        let qty = lots as f64 * m.lot;
        if lots == 0 || d * (mark - stop) <= 0. || d * (entry - stop) <= 0. {
            return false;
        }
        let fee = m.fee();
        let margin = 1. / f64::from(cfg.leverage);
        let cost = entry * (margin + (2. + if d < 0. { margin } else { 0. }) * fee) * qty;
        let buffer = m.round(stop - d * m.tick.max(stop * m.slip()), -d);
        let required = (d * (entry - buffer)
            + (entry + buffer) * fee
            + buffer * cfg.accounting.maintenance_bps / 10000.)
            * qty;
        let cash = cfg.accounting.capital + self.settled;
        if cash <= required || cost > cfg.capacity * cash {
            return false;
        }
        self.active = Some(Holding {
            order: a,
            start: first,
            entry,
            stop,
            goal,
            target: entry + d * goal,
            lots,
            carry: 0.,
            paid: 0.,
            trimmed: 0,
            trim_price: 0.,
            events: [0.; 4],
            end: 0.,
            exit: 0.,
            reason: 0,
            net: 0.,
            memory: m.base.blank(),
        });
        true
    }

    fn close(&mut self, m: &Management, at: f64, mid: f64, reason: u32) -> Holding {
        let mut p = self.active.take().expect("active position");
        let d = p.side();
        let exit = m.fill(mid, -d);
        let sold = p.trimmed as f64 * m.lot;
        let proceeds = sold * p.trim_price + p.remaining(m) * exit;
        let basis = p.entry * p.lots as f64 * m.lot;
        p.net = d * (proceeds - basis) - m.fee() * (proceeds + basis) - p.paid;
        p.end = at;
        p.exit = exit;
        p.reason = reason;
        self.free_at = at + f64::from(m.policy.cooldown);
        self.settled += p.net;
        let day = at as i64 / 86400;
        if self.last_day != day {
            self.streak = 0;
        }
        self.last_day = day;
        self.streak = if p.net < 0. { self.streak + 1 } else { 0 };
        if m.policy.loss_limit > 0 && self.streak >= m.policy.loss_limit {
            self.paused = Some(day);
        }
        p
    }

    fn update(
        &mut self,
        m: &Management,
        k: Point,
        advanced: bool,
        candle: bool,
    ) -> Result<Option<Holding>> {
        let Some(p) = &mut self.active else {
            return Ok(None);
        };
        let t = k.at;
        if t - f64::from(candle) * 0.001 <= p.start {
            return Ok(None);
        }
        let mid = k.mid;
        let d = p.side();
        let quote = mid * (1. - d * m.half());
        if !candle && d * (quote - p.stop) <= 0. {
            return Ok(Some(self.close(m, t, mid, 2)));
        }
        let f = k.frame;
        let values = [
            t,
            t - p.start,
            d,
            p.entry,
            mid,
            quote,
            100. * d * (quote - p.entry) / p.entry,
            p.stop,
            d * (p.entry - p.stop),
            p.goal,
            p.order.pulse.frame.atr,
            f.atr,
            f.bias,
            f.momentum,
            f.change,
            f.location,
            f.activity,
            f.adx,
            f.growth,
            f.dmi,
            f.channel,
            m.fee(),
            m.slip(),
            d * p.carry,
            k.last_signal as f64,
            p.trimmed as f64,
            m.tick,
            m.period as f64,
        ];
        let out = &mut p.memory[INPUTS.len()..];
        out[0] = p.target;
        out[1] = 0.;
        out[2] = 0.;
        if candle {
            m.base.evaluate(&values, &mut p.memory)?;
        }
        if advanced {
            let program = if candle { &m.candle } else { &m.quote };
            program.evaluate(&values, &mut p.memory)?;
        } else if !candle && d * (quote - p.target) >= 0. {
            return Ok(Some(self.close(m, t, mid, 1)));
        }
        let changes = &p.memory[INPUTS.len()..];
        ensure!(
            changes[0] > 0.
                && changes[1] >= 0.
                && changes[1].fract() == 0.
                && (0.0..=1.).contains(&changes[2]),
            "持仓规则输出的目标、退出码或减仓比例无效"
        );
        p.target = changes[0];
        // The timestamps of the first occurrence are observable features.
        for (index, value) in [(1, changes[4]), (2, changes[3]), (3, changes[5])] {
            if p.events[index] == 0. && value != 0. {
                p.events[index] = t;
            }
        }
        if changes[1] > 0. {
            let reason = changes[1] as u32;
            return Ok(Some(self.close(m, t, mid, reason)));
        }
        if changes[2] > 0. && p.trimmed == 0 {
            let trim = (p.lots as f64 * changes[2] + 1e-9).floor() as u64;
            if trim > 0 && trim < p.lots {
                p.trimmed = trim;
                p.events[0] = t;
                p.trim_price = m.fill(mid, -d);
            }
        }
        Ok(None)
    }
}

pub(crate) type HeldAtCutoff = [Option<(f64, f64)>; 2];
impl Books {
    pub(crate) fn at_cutoff(&self, cfg: &Management, at: f64) -> HeldAtCutoff {
        [&self.gate, &self.managed].map(|lane| {
            lane.active
                .as_ref()
                .filter(|p| p.start < at)
                .map(|p| (p.start, p.side() * p.remaining(cfg)))
        })
    }
    pub(crate) fn settle_cutoff(&mut self, snapshot: HeldAtCutoff, delta: f64) {
        for (lane, held) in [&mut self.gate, &mut self.managed]
            .into_iter()
            .zip(snapshot)
        {
            if let Some((start, qty)) = held {
                if let Some(p) = &mut lane.active
                    && p.start == start
                {
                    p.paid += qty * delta;
                    p.carry += delta;
                } else {
                    lane.settled -= qty * delta;
                }
            }
        }
    }
    pub fn holding(&self) -> Option<&Holding> {
        self.managed.active.as_ref()
    }
    pub fn enter(
        &mut self,
        cfg: &Management,
        a: Admission,
        first: f64,
        price: f64,
        mark: f64,
    ) -> bool {
        if cfg.policy.require_free && !self.gate.open(cfg, a, first, price, mark) {
            return false;
        }
        self.managed.open(cfg, a, first, price, mark)
    }
    pub fn fund(&mut self, cfg: &Management, t: f64, unit: f64) {
        for lane in [&mut self.gate, &mut self.managed] {
            if let Some(p) = &mut lane.active
                && t > p.start
            {
                p.paid += p.side() * p.remaining(cfg) * unit;
                p.carry += unit;
            }
        }
    }
    pub fn mark(&mut self, cfg: &Management, t: f64, price: f64) -> Option<Holding> {
        let hit = |lane: &Lane| {
            lane.active
                .as_ref()
                .is_some_and(|p| t >= p.start && p.side() * (price - p.stop) <= 0.)
        };
        if hit(&self.gate) {
            self.gate.close(cfg, t, price, 3);
        }
        hit(&self.managed).then(|| self.managed.close(cfg, t, price, 3))
    }
    pub fn update(
        &mut self,
        cfg: &Management,
        tick: Point,
        candle: bool,
    ) -> Result<Option<Holding>> {
        self.gate.update(cfg, tick, false, candle)?;
        self.managed.update(cfg, tick, true, candle)
    }
}
