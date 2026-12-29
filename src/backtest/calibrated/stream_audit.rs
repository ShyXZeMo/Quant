//! Verification harness only. Feed references one edge at a time and give the
//! online engine no access to later exits. Market prints are matched by the
//! archive broker. The reference report is read only after simulation.
use super::{Job, broker, input};
use crate::{
    domain::decode,
    engine::{
        Reason, Step,
        layered::{
            Decisions,
            path::Reference,
            stream::{Edge, Flow, Paper},
        },
    },
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Debug)]
struct Leg {
    change: i64,
    at: f64,
    value: f64,
    reason: Reason,
    requested: f64,
}
#[derive(Deserialize)]
struct Trade {
    legs: Vec<Leg>,
}
#[derive(Deserialize)]
struct Row {
    trade: Trade,
    equity: f64,
}

struct Feed<'a> {
    d: Decisions<'a>,
    flow: Flow,
    tape: input::Tape,
    receipt: Option<(u64, broker::Fill)>,
    last_print: usize,
    until: f64,
    legs: Vec<(Leg, f64)>,
}
impl Feed<'_> {
    fn booked(&mut self, t: f64, requested: f64, value: f64, step: Step) -> Result<()> {
        let f = &step.fills[0];
        self.legs.push((
            Leg {
                change: if f.action.increase() { f.lots } else { -f.lots },
                at: t,
                requested,
                value,
                reason: f.reason,
            },
            step.point.equity,
        ));
        self.flow.drain(&self.d, t)?;
        Ok(())
    }
    fn pending(&mut self) -> Result<()> {
        let Some(ticket) = &self.flow.pending else {
            self.receipt = None;
            return Ok(());
        };
        if self.receipt.is_some_and(|v| v.0 == ticket.order.id) {
            return Ok(());
        }
        if let Some(level) = ticket.limit {
            let requested = ticket.requested;
            let at = ticket.visible;
            let value = level * ticket.order.lots as f64 * self.d.lot;
            let step = Paper::default().instant(&self.d, &mut self.flow)?.unwrap();
            self.booked(at, requested, value, step)?;
            // A queued entry can become executable as the same net exit fills.
            return self.pending();
        }
        let lag = f64::from(self.d.cfg.costs.simulation.latency_secs);
        let send = (ticket.requested + lag).max(ticket.visible);
        self.receipt = self
            .tape
            .market(
                &self.d,
                send,
                if ticket.order.buy() { 1. } else { -1. },
                ticket.order.lots as f64 * self.d.lot,
                self.last_print,
                self.until,
            )?
            .map(|f| (ticket.order.id, f));
        Ok(())
    }
    fn follow(&mut self, mut updates: VecDeque<(f64, Edge)>) -> Result<()> {
        let mut i = self.tape.bars.upper(self.flow.start as f64)?;
        let mut prev = self.flow.start as f64;
        loop {
            let next = updates.front().map_or(self.until, |u| u.0);
            // Advance the same close clock even with no live orders.
            if i >= self.tape.bars.len {
                break;
            }
            let [bar, quote, first, open, ..] = self.tape.bars.row(i)?;
            let fill = self.receipt.map_or(self.until, |r| r.1.at);
            let expire = self
                .flow
                .active
                .as_ref()
                .and_then(|p| p.wait)
                .map_or(self.until, |w| w.expires);
            let at = bar.min(next).min(fill).min(expire);
            if at >= self.until {
                break;
            }
            ensure!(
                at >= prev,
                "clock moved backwards from {prev}, bar {bar}, signal {next}, receipt {fill}, deadline {expire}"
            );
            let mark = self.tape.marks.known(at)?[1];
            let fund = &self.tape.funding;
            let n = fund.through(at);
            let settlement =
                (n > fund.through(prev)).then(|| (fund.0[n - 1][0], fund.delta(prev, at)));
            prev = at;
            let mut releases = vec![];
            let mut opening = vec![];
            while updates.front().is_some_and(|u| u.0 == at) {
                let edge = updates.pop_front().unwrap().1;
                if matches!(edge, Edge::Admit(_)) {
                    opening.push(edge)
                } else {
                    releases.push(edge)
                }
            }
            self.flow.mark = mark;
            if bar == at {
                // Same-clock interruptions precede a passive crossing. Do
                // not include admissions whose confirmation lands later.
                releases.append(&mut opening);
                if first == bar {
                    self.flow
                        .advance_idle(&self.d, bar, settlement.map(|(_, v)| v))?;
                    if self.flow.marked(&self.d, bar, mark)?.is_none() {
                        for edge in releases {
                            self.flow.edge(&self.d, bar, edge)?;
                        }
                    }
                } else {
                    self.flow.sample(
                        &self.d,
                        [bar, quote, first, open],
                        mark,
                        settlement,
                        releases,
                    )?;
                }
                i += 1;
            } else {
                ensure!(
                    settlement.is_none() || self.flow.balance.lots == 0,
                    "settlement without aligned mark"
                );
                for e in releases {
                    self.flow.edge(&self.d, at, e)?;
                }
            }
            if expire == at {
                self.flow.timeout(&self.d, at)?;
            }
            if fill == at
                && let Some((id, r)) = self.receipt.take()
                && let Some(ticket) = self.flow.pending.as_ref().filter(|t| t.order.id == id)
            {
                let requested = ticket.requested;
                self.last_print = r.next;
                let step = self.flow.simulated(&self.d, at, r.value)?;
                self.booked(at, requested, r.value, step)?;
            }
            for edge in opening {
                self.flow.edge(&self.d, at, edge)?;
            }
            self.pending()?;
        }
        Ok(())
    }
}

fn compare(path: &Path, source: &Path) -> Result<()> {
    let job: Job = decode(&fs::read(path.join("job.json"))?)?;
    let start = job.data.trade_from.unwrap();
    let bound = job.strategy.calibrated.as_ref().unwrap();
    let d = Decisions::new(&bound.policy)?;
    let (mut tape, rows) = input::open(&source.join(&d.cfg.calibrated.archive), d.cfg, || Ok(()))?;
    let mut edges = VecDeque::new();
    for r in rows.into_iter().filter(|r| r.entry.at >= start as f64) {
        let id = r.entry.id;
        edges.push_back((
            r.stop_at,
            Edge::Admit(Reference {
                entry: r.entry,
                stop: r.stop,
                stop_at: r.stop_at,
                units: r.units,
            }),
        ));
        for e in r.releases {
            edges.push_back((
                e.at,
                Edge::Release {
                    id,
                    at: e.at,
                    cumulative: e.cumulative,
                },
            ));
        }
    }
    edges.make_contiguous().sort_by(|a, b| a.0.total_cmp(&b.0));
    let mark = tape.marks.known(start as f64)?[1];
    let quote = tape.bars.known(start as f64)?[1];
    let flow = Flow::new(&d, start, mark, [[start as f64, quote]].into())?;
    let mut run = Feed {
        d,
        tape,
        flow,
        receipt: None,
        last_print: 0,
        until: bound.until as f64,
        legs: vec![],
    };
    run.follow(edges).with_context(|| {
        format!(
            "after {} receipts at {}",
            run.legs.len(),
            run.flow.last_close
        )
    })?;
    let mut n = 0;
    let mut closed = 0;
    for line in fs::read_to_string(path.join("execution.jsonl"))?.lines() {
        let r: Row = decode(line.as_bytes())?;
        for leg in r.trade.legs {
            let (got, _) = run.legs.get(n).context("missing streamed receipt")?;
            ensure!(
                got.change == leg.change
                    && got.reason == leg.reason
                    && (leg.requested - got.requested).abs() < 1e-6
                    && (leg.at - got.at).abs() < 1e-6
                    && (leg.value - got.value).abs() < 1e-7,
                "receipt {n}, trade {closed}: {got:?} expected {leg:?}"
            );
            n += 1;
        }
        ensure!(
            (run.legs[n - 1].1 - r.equity).abs() < 1e-7,
            "trade {closed} equity mismatch"
        );
        closed += 1;
    }
    ensure!(n == run.legs.len(), "unexpected additional receipts");
    eprintln!("matched {n} receipts and {closed} settlements");
    Ok(())
}

#[test]
#[ignore = "operator-provided offline report and matching price archive"]
fn compare_streaming_execution() -> Result<()> {
    let path = PathBuf::from(std::env::var("QX_AUDIT_REPORT")?);
    let source = PathBuf::from(std::env::var("QX_AUDIT_DATA")?).join("cache/signals");
    compare(&path, &source)
}
