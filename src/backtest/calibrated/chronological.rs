//! Concurrent positions cannot be replayed one completed trade at a time.
//! Merge input clocks, pass only visible events to the same live portfolio,
//! and let its paper adapter share each observed print in order of arrival.
use super::{
    Job, Summary,
    input::{Instruction, Tape},
    journal::{Journal, Leg},
};
use crate::engine::{
    Step,
    layered::{
        Decisions,
        path::Reference,
        stream::{Edge, Paper, Portfolio, Report, Trade},
    },
};
use crate::market::policy::{Evaluation, Matching, Runtime, Trigger};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{collections::VecDeque, path::Path};

fn events(rows: Vec<Instruction>, start: i64) -> VecDeque<Edge> {
    let mut edges = Vec::with_capacity(rows.len() * 2);
    for r in rows.into_iter().filter(|r| r.entry.at >= start as f64) {
        let id = r.entry.id;
        edges.push(Edge::Admit(Reference {
            entry: r.entry,
            stop: r.stop,
            stop_at: r.stop_at,
            units: r.units,
        }));
        for a in r.releases {
            edges.push(Edge::Release {
                id,
                at: a.at,
                cumulative: a.cumulative,
            });
        }
    }
    // Stable order within a timestamp: an earlier reference releases before
    // a new one. A newly admitted reference cannot release before it exists.
    edges.sort_by(|a, b| a.visible().total_cmp(&b.visible()));
    edges.into()
}

struct Replay<'a> {
    d: Decisions<'a>,
    account: Portfolio,
    paper: Paper,
    journal: Journal,
    tape: Tape,
    print: usize,
    runtime: Runtime,
    trigger: Trigger,
    until: f64,
}
impl Replay<'_> {
    fn record(&mut self, steps: Vec<Step>) -> Result<()> {
        for step in steps {
            self.journal.streamed(step)?;
        }
        Ok(())
    }
    fn receipt(&mut self, i: usize, report: Report, fallback: bool) -> Result<()> {
        let f = self.account.leg(i);
        let basket = f.active.as_ref().context("成交缺少对应分仓记录")?;
        let id = basket.reference.entry.id;
        let signal_at = basket.reference.entry.at;
        let budget = basket.plan.budget;
        let side = basket.reference.entry.side;
        let funding = f.balance.funds;
        let ticket = f.pending.as_ref().context("缺少对应委托")?;
        let change = if ticket.order.action.increase() {
            ticket.order.remaining()
        } else {
            -ticket.order.remaining()
        };
        let leg = Leg {
            requested: ticket.requested,
            at: report.at,
            change,
            value: report.value,
            fallback,
            reason: ticket.order.reason,
        };
        let submit = ticket.visible;
        let steps = self.account.accept(&self.d, report)?;
        let step = &steps[0];
        let fill = &step.fills[0];
        let remaining = if side > 0 {
            step.point.long_lots
        } else {
            -step.point.short_lots
        };
        self.journal.audit_fill(&json!({
            "trade":{"id":id,"side":side,"signal_at":signal_at,"submit":submit,"loss_budget":budget,"legs":[leg]},
            "order_id":fill.order_id,"fees":report.fee,"funding":funding,"net":fill.trade_net.unwrap_or(0.),
            "equity":step.point.equity,"drawdown_pct":step.point.drawdown_pct,"open_lots":remaining
        }))?;
        self.record(steps)
    }
    fn immediate(&mut self) -> Result<()> {
        loop {
            let mut confirmed = None;
            for (i, _) in self.account.pending() {
                if let Some(r) = self.paper.immediate(&self.d, self.account.leg(i))? {
                    confirmed = Some((i, r));
                    break;
                }
            }
            let Some((i, r)) = confirmed else {
                return Ok(());
            };
            self.receipt(i, r, false)?;
        }
    }
    fn send(&self, t: &crate::engine::layered::stream::Ticket) -> f64 {
        (t.requested + f64::from(self.d.cfg.costs.simulation.latency_secs)).max(t.visible)
    }
    fn consume(&mut self, mut trade: Trade, through: u64) -> Result<()> {
        let pending = self
            .account
            .pending()
            .into_iter()
            .filter(|(_, t)| t.order.id <= through && t.limit.is_none())
            .map(|(i, t)| (i, self.send(t)))
            .collect::<Vec<_>>();
        for (i, send) in pending {
            let at = trade.micros as f64 / 1e6;
            if self.runtime.matching == Matching::Bars
                || (self.runtime.matching == Matching::Trades && !self.tape.covered(send, at))
            {
                if let Some(report) = self.paper.estimate(&self.d, self.account.leg(i), trade)? {
                    self.receipt(i, report, true)?;
                }
                continue;
            }
            let fallback =
                trade.micros as f64 / 1e6 > send + f64::from(self.d.cfg.costs.fill_window_secs);
            if !fallback && !self.tape.covered(send, trade.micros as f64 / 1e6) {
                continue;
            }
            if let Some(report) = self
                .paper
                .observe(&self.d, self.account.leg(i), &mut trade)?
            {
                self.receipt(i, report, fallback)?;
            }
        }
        Ok(())
    }
    fn next_print(&mut self, now: f64) -> Result<f64> {
        if self.runtime.matching == Matching::Bars && !self.runtime.evaluation.intrabar() {
            return Ok(self.until);
        }
        let send = if self.runtime.evaluation.intrabar() {
            now
        } else {
            self.account
                .legs()
                .filter_map(|f| f.pending.as_ref())
                .map(|t| self.send(t))
                .fold(self.until, f64::min)
        };
        if send >= self.until {
            return Ok(self.until);
        }
        let stamp = (send * 1e6).round_ties_even();
        if self.print < self.tape.trades.len && self.tape.trades.row(self.print)?[0] < stamp {
            self.print = self.tape.trades.lower(stamp)?;
        }
        if self.print >= self.tape.trades.len {
            return Ok(self.until);
        }
        Ok(self.tape.trades.row(self.print)?[0] / 1e6)
    }
    /// Find the first admissible opening. An exchange-reported gap takes
    /// effect at the first missing window, even if the order was transmitted
    /// while coverage was still complete. Never book a future open early.
    fn next_open(&mut self, now: f64) -> Result<f64> {
        let delay = f64::from(self.d.cfg.costs.fill_window_secs);
        let mut earliest = self.until;
        for (_, t) in self.account.pending() {
            if t.limit.is_some() {
                continue;
            }
            let send = self.send(t);
            if send >= earliest {
                continue;
            }
            let after = now.max(send);
            let mut i = self.tape.bars.upper(after)?;
            while i < self.tape.bars.len {
                let [close, _, open, ..] = self.tape.bars.row(i)?;
                if open == close {
                    i += 1;
                    continue;
                }
                if open >= earliest {
                    break;
                }
                if open > now
                    && open >= send
                    && (self.runtime.matching == Matching::Bars
                        || open > send + delay
                        || (self.runtime.matching == Matching::Trades
                            && !self.tape.covered(send, open)))
                {
                    earliest = open;
                    break;
                }
                i += 1;
            }
        }
        Ok(earliest)
    }
    fn play(
        &mut self,
        mut changes: VecDeque<Edge>,
        progress: &mut impl FnMut(u64) -> Result<()>,
        observe: &mut crate::backtest::Observe<'_>,
    ) -> Result<()> {
        let start = self.account.primary.start;
        let mut now = start as f64;
        let mut bars = self.tape.bars.upper(now)?;
        let mut marks = self.tape.marks.upper(now)?;
        let mut rates = self.tape.funding.through(now);
        let mut next_progress = now;
        let mut opening_limit = None;
        while now < self.until {
            let next = changes.front().map_or(self.until, Edge::visible);
            if self
                .account
                .legs()
                .all(|f| f.active.is_none() && f.pending.is_none())
            {
                // Flat intervals have no orders, funding or risk. Retain the
                // closes needed by a subsequent pullback and expire no orders.
                let from = next
                    - f64::from(self.d.cfg.allocation.lookback_secs)
                    - 2. * self.tape.step as f64;
                if from > now + 1800. && !self.runtime.evaluation.intrabar() {
                    bars = self.tape.bars.lower(from)?;
                    marks = self.tape.marks.lower(from)?;
                    rates = self.tape.funding.through(from);
                    now = from;
                }
            }
            let bar = if bars < self.tape.bars.len {
                self.tape.bars.row(bars)?[0]
            } else {
                self.until
            };
            let mark = if marks < self.tape.marks.len {
                self.tape.marks.row(marks)?[0]
            } else {
                self.until
            };
            let rate = self.tape.funding.0.get(rates).map_or(self.until, |r| r[0]);
            let expire = self
                .account
                .legs()
                .filter(|f| f.pending.is_none())
                .filter_map(|f| f.active.as_ref()?.wait.map(|w| w.expires))
                .fold(self.until, f64::min);
            let print = self.next_print(now)?;
            let fallback = self.next_open(now)?;
            let at = bar
                .min(mark)
                .min(rate)
                .min(next)
                .min(print)
                .min(fallback)
                .min(expire);
            if at >= self.until {
                // New orders are excluded at the right boundary. An
                // existing position still owes settlement at the close.
                if rate == self.until && rates < self.tape.funding.0.len() {
                    let delta = self.tape.funding.cumulative(rates + 1)
                        - self.tape.funding.cumulative(rates);
                    self.account.fund(rate, delta)?;
                }
                break;
            }
            ensure!(at >= now, "精细撮合时钟倒退");
            now = at;
            let reporting = now >= next_progress;
            if reporting {
                progress(((now as i64 - start) / self.tape.step) as u64)?;
                next_progress = now + 3600.;
            }
            let sequence = self.account.primary.sequence;
            let previous = opening_limit
                .take()
                .filter(|(ts, _)| *ts == at)
                .map_or(sequence, |(_, id)| id);
            let funding = if rate == at {
                let delta =
                    self.tape.funding.cumulative(rates + 1) - self.tape.funding.cumulative(rates);
                rates += 1;
                if bar == at {
                    Some((at, delta))
                } else {
                    self.account.fund(at, delta)?;
                    None
                }
            } else {
                None
            };
            let value = if mark == at {
                let p = self.tape.marks.row(marks)?[1];
                marks += 1;
                p
            } else {
                self.tape.marks.known(at)?[1]
            };
            let mut edges = vec![];
            while changes.front().is_some_and(|e| e.visible() == at) {
                edges.push(changes.pop_front().unwrap());
            }
            if bar == at {
                let [t, c, first, open, ..] = self.tape.bars.row(bars)?;
                bars += 1;
                let steps = if first == t {
                    self.account
                        .idle(&self.d, t, value, funding.map(|(_, v)| v), edges)?
                } else {
                    self.account
                        .sample(&self.d, [t, c, first, open], value, funding, edges)?
                };
                self.record(steps)?;
            } else {
                let steps = self.account.marked(&self.d, at, value)?;
                let margin = !steps.is_empty();
                self.record(steps)?;
                if !margin {
                    for e in edges {
                        if let Some(s) = self.account.edge(&self.d, at, e)? {
                            self.journal.streamed(s)?;
                        }
                    }
                }
            }
            if expire == at {
                let steps = self.account.timeout(&self.d, at)?;
                self.record(steps)?;
            }
            self.immediate()?;
            if print == at {
                let [stamp, price, units] = self.tape.trades.row(self.print)?;
                self.print += 1;
                let covered = self.tape.covered(at, at);
                if covered && self.runtime.evaluation.intrabar() {
                    self.account.quote(price);
                }
                self.consume(
                    Trade {
                        micros: stamp as i64,
                        price,
                        units,
                        first: false,
                    },
                    previous,
                )?;
                if covered
                    && self
                        .trigger
                        .due(self.runtime.evaluation, stamp as i64 / 1000)
                {
                    let steps = self.account.intrabar(
                        &self.d,
                        at,
                        price,
                        (at as i64 / self.tape.step + 1) * self.tape.step,
                    )?;
                    self.record(steps)?;
                }
            }
            // A close-only clock may have skipped the tape while flat. If
            // this event created the first order, a print with its timestamp
            // can be the observation that triggered it, never its own fill.
            if print != at && self.account.primary.sequence > sequence {
                opening_limit = Some((at, previous));
            }
            if fallback == at {
                let i = self.tape.bars.upper(at)?;
                let [_, _, open, price, ..] = self.tape.bars.row(i)?;
                ensure!(open == at, "补位首笔时间不一致");
                self.consume(
                    Trade {
                        micros: (at * 1e6).round() as i64,
                        price,
                        units: 0.,
                        first: true,
                    },
                    previous,
                )?;
            }
            self.immediate()?;
            let stats = self.account.stats();
            if reporting || self.account.primary.sequence > sequence {
                observe(&self.account.point(&self.d, now), &stats);
            }
            if stats.maintenance_calls > 0 {
                break;
            }
        }
        Ok(())
    }
}

pub(super) fn run(
    job: &Job,
    report: &Path,
    d: Decisions<'_>,
    mut tape: Tape,
    rows: Vec<Instruction>,
    mut progress: impl FnMut(u64) -> Result<()>,
    observe: &mut crate::backtest::Observe<'_>,
) -> Result<Summary> {
    let start = job.data.trade_from.unwrap();
    let until = job.strategy.calibrated.as_ref().unwrap().until as f64;
    let mark = tape.marks.known(start as f64)?[1];
    let mut prior = VecDeque::new();
    let first = tape
        .bars
        .lower((start - i64::from(d.cfg.allocation.lookback_secs) - tape.step) as f64)?;
    let begin = tape.bars.upper(start as f64)?;
    for i in first..begin {
        let [at, c, ..] = tape.bars.row(i)?;
        prior.push_back([at, c]);
    }
    let samples = tape.bars.upper(until)? - begin;
    let account = Portfolio::archived(&d, start, mark, prior)?;
    let mut s = Replay {
        d,
        account,
        paper: Paper::default(),
        journal: Journal::open(report)?,
        tape,
        runtime: job
            .strategy
            .calibrated
            .as_ref()
            .unwrap()
            .runtime
            .unwrap_or(Runtime {
                evaluation: Evaluation::Close,
                matching: Matching::Auto,
            }),
        trigger: Trigger::default(),
        print: 0,
        until,
    };
    s.play(events(rows, start), &mut progress, observe)?;
    s.account.quote(s.tape.bars.known(until)?[1]);
    let end_mark = s.tape.marks.known(until)?[1];
    let steps = s.account.marked(&s.d, until, end_mark)?;
    s.record(steps)?;
    s.immediate()?;
    let point = s.account.point(&s.d, until);
    observe(&point, &s.account.stats());
    s.journal.totals(&s.account)?;
    s.journal.finish(
        report,
        job,
        point,
        start,
        samples as u64,
        s.account.stats().max_drawdown_pct,
    )
}
