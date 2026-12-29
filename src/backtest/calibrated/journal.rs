//! Publish through the normal report writer. Preserve fractional receipt times
//! and limit-order details in a separately checksummed line ledger.
use super::super::report::Details;
use super::account::Balance;
use crate::{
    backtest::Summary,
    config::Job,
    domain::fingerprint,
    engine::{
        Equity, Fill, Order, Signal, Step,
        layered::{Entry, Plan},
    },
    storage::write_json,
};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Serialize)]
pub(super) struct Leg {
    pub requested: f64,
    pub at: f64,
    pub change: i64,
    pub value: f64,
    pub fallback: bool,
    pub reason: crate::engine::Reason,
}
#[derive(Serialize)]
pub(super) struct Limit {
    pub posted: f64,
    pub at: f64,
    pub price: f64,
    pub observed: f64,
}
#[derive(Serialize)]
pub(super) struct Trade {
    pub id: i64,
    pub signal_at: f64,
    pub side: i8,
    pub submit: f64,
    pub queued: bool,
    pub equity_before: f64,
    pub loss_budget: f64,
    pub plan_lots: i64,
    pub tags: BTreeSet<String>,
    pub legs: Vec<Leg>,
    pub target_bps: f64,
    pub limit: Option<Limit>,
    pub deferred: bool,
    pub liquidated: bool,
}

pub(super) struct Journal {
    details: Details,
    audit: BufWriter<File>,
    pub sequence: u64,
    cancelled: u64,
    confirmed: Option<u64>,
    pending: Vec<Order>,
    steps: u64,
    signals: u64,
    closed: u64,
    wins: u64,
    fees: f64,
    funding: f64,
    liquidations: u64,
    realized: f64,
}
impl Journal {
    pub fn open(path: &Path, observe: super::super::Observe) -> Result<Self> {
        Ok(Self {
            details: Details::new(path, None, true, observe)?,
            audit: BufWriter::new(File::create(path.join("execution.jsonl"))?),
            sequence: 0,
            cancelled: 0,
            confirmed: None,
            pending: vec![],
            steps: 0,
            signals: 0,
            closed: 0,
            wins: 0,
            fees: 0.,
            funding: 0.,
            liquidations: 0,
            realized: 0.,
        })
    }
    pub fn close_bar(&mut self, [ts, close, _, open, high, low, volume]: [f64; 7]) {
        self.details.close_bar(crate::domain::Bar {
            ts: ts as i64,
            open,
            high,
            low,
            close,
            volume,
            ..Default::default()
        });
    }
    // Legacy instruction archives can process several fills per signal.
    // Only publish their tape up to the settled event clock.
    pub fn through(&mut self, tape: &mut super::Tape, index: &mut usize, at: f64) -> Result<()> {
        if self.details.observing() {
            while *index < tape.bars.len {
                let row = tape.bars.row(*index)?;
                if row[0] > at {
                    break;
                }
                self.close_bar(row);
                *index += 1;
            }
        }
        Ok(())
    }
    fn emit(
        &mut self,
        point: Equity,
        signal: Option<Signal>,
        order: Option<(Order, Fill)>,
    ) -> Result<()> {
        let mut step = Step {
            point,
            signal,
            fills: vec![],
            orders: vec![],
            observed_ms: None,
            cancelled: vec![],
        };
        if let Some((order, fill)) = order {
            step.orders.push(order);
            step.fills.push(fill);
        }
        self.steps += 1;
        self.details.push(self.steps, step)
    }
    pub fn signal(
        &mut self,
        e: &Entry,
        at: f64,
        b: &Balance,
        plan: Option<&Plan>,
        reason: Option<&str>,
    ) -> Result<()> {
        self.signals += 1;
        let s = e.signal(at, b.cash, plan, reason);
        self.emit(b.point(at, e.mark, e.quote, 0.), Some(s), None)
    }
    pub fn flush_extrema(&mut self, b: &mut Balance) -> Result<()> {
        for p in b.extrema.drain(..) {
            self.emit(p, None, None)?;
        }
        Ok(())
    }
    pub fn record(&mut self, point: Equity, order: Order, fill: Fill) -> Result<()> {
        self.sequence += 1;
        self.realized += fill.realized;
        self.emit(point, None, Some((order, fill)))
    }
    pub fn trade(&mut self, t: &Trade, b: &Balance, mark: f64) -> Result<()> {
        let equity = b.point(0., mark, mark, 0.).equity;
        let net = equity - t.equity_before;
        if b.lots == 0 {
            self.closed += 1;
            self.wins += u64::from(net > 0.);
        }
        self.liquidations += u64::from(t.liquidated);
        self.fees += b.fees;
        self.funding += b.funds;
        ensure!(
            [equity, b.fees, b.funds, b.cushion, b.peak, b.drawdown]
                .into_iter()
                .all(f64::is_finite),
            "回测产生了无效的结算金额"
        );
        let row = json!({"trade":t,"fees":b.fees,"funding":b.funds,"gross":net+b.fees+b.funds,"net":net,
            "equity":equity,"low":b.trough,"peak":b.peak,"drawdown_pct":b.drawdown,"max_gap_secs":b.gap,
            "min_buffer":b.cushion,"open_lots":b.lots});
        serde_json::to_writer(&mut self.audit, &row)?;
        self.audit.write_all(b"\n")?;
        Ok(())
    }
    /// A streaming portfolio can have overlapping trades. Keep the audit
    /// in receipt order, using one line per execution with its reference ID.
    pub fn streamed(&mut self, step: Step) -> Result<()> {
        self.steps += 1;
        self.signals += u64::from(step.signal.is_some());
        self.sequence += step.orders.len() as u64;
        self.cancelled += step.cancelled.len() as u64;
        self.details.push(self.steps, step)
    }
    pub fn audit_fill(&mut self, row: &serde_json::Value) -> Result<()> {
        serde_json::to_writer(&mut self.audit, row)?;
        self.audit.write_all(b"\n")?;
        Ok(())
    }
    pub fn totals(&mut self, p: &crate::engine::layered::stream::Portfolio) -> Result<()> {
        let stats = p.stats();
        self.confirmed = Some(stats.fills);
        self.fees = stats.fees;
        self.funding = stats.funding;
        self.realized = stats.realized;
        self.closed = stats.completed;
        self.wins = stats.wins;
        self.liquidations = stats.maintenance_calls;
        self.pending = p
            .pending()
            .into_iter()
            .map(|(_, t)| t.order.clone())
            .collect();
        ensure!(
            self.sequence == stats.fills + self.cancelled + self.pending.len() as u64,
            "委托、撤销与回执数量不符"
        );
        Ok(())
    }
    pub fn finish(
        mut self,
        dir: &Path,
        job: &Job,
        point: Equity,
        start: i64,
        samples: u64,
        drawdown: f64,
    ) -> Result<Summary> {
        self.emit(point.clone(), None, None)?;
        self.details.finish(dir)?;
        self.audit.flush()?;
        let a = &job.strategy;
        let capital = job.simulation.capital;
        let data = job.data.archive.as_ref().unwrap();
        let summary = Summary {
            engine_version: crate::ENGINE_VERSION.into(),
            strategy_id: a.id.clone(),
            strategy_name: a.name.clone(),
            strategy_sha256: fingerprint(a)?,
            model_version: Some(format!("calibrated@{data}")),
            basis_source: None,
            data_version: job.data.version.clone(),
            tape_sha256: data.clone(),
            symbol: a.symbol.clone(),
            start,
            end: point.ts,
            samples,
            signals: self.signals,
            orders: self.sequence,
            cancelled: self.cancelled,
            fills: self.confirmed.unwrap_or(self.sequence),
            closed_trades: self.closed,
            wins: self.wins,
            capital,
            cash: point.cash,
            equity: point.equity,
            return_pct: 100. * (point.equity / capital - 1.),
            realized: self.realized,
            unrealized: point.equity - point.cash,
            fees: self.fees,
            funding: self.funding,
            max_drawdown_pct: drawdown,
            long_lots: point.long_lots,
            short_lots: point.short_lots,
            pending: self.pending,
            maintenance_calls: self.liquidations,
            protection: None,
        };
        write_json(&dir.join("job.json"), job)?;
        write_json(&dir.join("summary.json"), &summary)?;
        write_json(
            &dir.join("checkpoint.json"),
            &json!({"format":"calibrated.v1","archive":data,"until":point.ts,"resumable":false}),
        )?;
        super::super::report::manifest(dir, &summary)?;
        Ok(summary)
    }
}
