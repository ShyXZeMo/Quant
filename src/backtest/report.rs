use crate::{
    ENGINE_VERSION,
    config::Job,
    domain::{Side, fingerprint},
    engine::{Engine, Equity, Fill, Order, Signal, Step, money},
    storage::{
        columnar::{Audit, Cancelled, Record, Table},
        hash_file, read_json, write_json,
    },
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    pub engine_version: String,
    pub strategy_id: String,
    pub strategy_name: String,
    pub strategy_sha256: String,
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_source: Option<String>,
    pub data_version: String,
    pub tape_sha256: String,
    pub symbol: String,
    pub start: i64,
    pub end: i64,
    pub samples: u64,
    pub signals: u64,
    pub orders: u64,
    pub cancelled: u64,
    pub fills: u64,
    pub closed_trades: u64,
    pub wins: u64,
    pub capital: f64,
    pub cash: f64,
    pub equity: f64,
    pub return_pct: f64,
    pub realized: f64,
    pub unrealized: f64,
    pub fees: f64,
    pub funding: f64,
    pub max_drawdown_pct: f64,
    pub long_lots: i64,
    pub short_lots: i64,
    pub pending: Vec<Order>,
    pub maintenance_calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection: Option<crate::engine::Outcome>,
}

impl Summary {
    pub(super) fn new(
        job: &Job,
        plan: &crate::strategy::Plan,
        e: &Engine,
        from: i64,
        tape: String,
    ) -> Result<Self> {
        let s = &job.strategy;
        let a = &e.account;
        let t = &a.stats;
        let b = e.last.context("缺少有效行情")?;
        let equity = money(a.equity(b.mark(), job.instrument.units()));
        Ok(Self {
            engine_version: ENGINE_VERSION.into(),
            strategy_id: s.id.clone(),
            strategy_name: s.name.clone(),
            strategy_sha256: fingerprint(s)?,
            model_version: s
                .model
                .as_ref()
                .filter(|_| plan.uses_model())
                .map(|m| format!("{}@{}", m.id, m.version)),
            basis_source: job.basis.as_ref().map(|basis| basis.source.clone()),
            data_version: job.data.version.clone(),
            tape_sha256: tape,
            symbol: s.symbol.clone(),
            start: job.data.trade_from.unwrap_or(from),
            end: b.ts,
            samples: e.samples,
            signals: e.signals,
            orders: e.orders,
            cancelled: e.cancelled,
            fills: t.fills,
            closed_trades: t.completed,
            wins: t.wins,
            capital: job.simulation.capital,
            cash: a.cash,
            equity,
            return_pct: 100. * (equity / job.simulation.capital - 1.),
            realized: t.realized,
            unrealized: money(equity - a.cash),
            fees: t.fees,
            funding: t.funding,
            max_drawdown_pct: t.max_drawdown_pct,
            long_lots: a.lots(Side::Long),
            short_lots: a.lots(Side::Short),
            pending: a.orders().cloned().collect(),
            maintenance_calls: t.maintenance_calls,
            protection: a.performance.as_ref().map(|m| m.report.clone()),
        })
    }
}

/// JSON stays small even for a multi-year tape. Full resolution lives in Parquet.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Preview {
    pub equity: Vec<Equity>,
    pub fills: VecDeque<Fill>,
    pub signals: VecDeque<Signal>,
    pub stride: u64,
}

impl Preview {
    fn sample(&mut self, i: u64, step: &Step) {
        self.stride = self.stride.max(1);
        if (i - 1).is_multiple_of(self.stride) {
            self.equity.push(step.point.clone());
            if self.equity.len() > 1200 {
                let mut index = 0;
                self.equity.retain(|_| {
                    index += 1;
                    index % 2 == 1
                });
                self.stride *= 2;
            }
        }
        self.activity(step)
    }
    fn activity(&mut self, step: &Step) {
        for f in &step.fills {
            self.fills.push_back(f.clone());
        }
        if let Some(s) = &step.signal {
            self.signals.push_back(s.clone());
        }
        while self.fills.len() > 200 {
            self.fills.pop_front();
        }
        while self.signals.len() > 200 {
            self.signals.pop_front();
        }
    }
}

pub(super) struct Details {
    observe: super::Observe,
    trades: Table<Fill>,
    equity: Table<Equity>,
    signals: Table<Signal>,
    audit: Option<Table<Audit>>,
    audit_rows: u32,
    orders: Table<Order>,
    cancelled: Table<Cancelled>,
    preview: Preview,
    last: Option<Equity>,
}

impl Details {
    pub fn new(
        dest: &Path,
        prior: Option<&Path>,
        audit: bool,
        observe: super::Observe,
    ) -> Result<Self> {
        fn start<T: Record>(name: &str, dir: &Path, prior: Option<&Path>) -> Result<Table<T>> {
            let mut table = Table::create(&dir.join(name))?;
            if let Some(p) = prior {
                table.append_encoded(&p.join(name))?;
            }
            Ok(table)
        }
        let mut preview: Preview = match prior {
            Some(path) => read_json(&path.join("preview.json"))?,
            None => Preview::default(),
        };
        let last = preview.equity.last().cloned();
        if let Some(p) = prior {
            let summary: Summary = read_json(&p.join("summary.json"))?;
            if !(summary.samples - 1).is_multiple_of(preview.stride.max(1)) {
                preview.equity.pop();
            }
        }
        Ok(Self {
            observe,
            trades: start("trades.parquet", dest, prior)?,
            equity: start("equity.parquet", dest, prior)?,
            signals: start("signals.parquet", dest, prior)?,
            audit: if audit {
                Some(start("evidence.parquet", dest, prior)?)
            } else {
                None
            },
            audit_rows: 0,
            orders: start("orders.parquet", dest, prior)?,
            cancelled: start("cancelled.parquet", dest, prior)?,
            preview,
            last,
        })
    }

    pub(super) fn close_bar(&mut self, bar: crate::domain::Bar) {
        if let Some(observe) = &mut self.observe {
            observe(super::Observation::Close(bar));
        }
    }
    pub(super) fn observing(&self) -> bool {
        self.observe.is_some()
    }

    pub fn push(&mut self, number: u64, step: Step) -> Result<()> {
        self.preview.sample(number, &step);
        self.last = Some(step.point.clone());
        self.equity.push(step.point.clone())?;
        self.events(step)
    }
    // Intermediate prints are not additional closed equity samples.
    pub(super) fn intrabar(&mut self, step: Step) -> Result<()> {
        self.preview.activity(&step);
        self.events(step)
    }
    fn events(&mut self, step: Step) -> Result<()> {
        for row in step.fills {
            if let Some(observe) = &mut self.observe {
                observe(super::Observation::Fill(&row));
            }
            self.trades.push(row)?;
        }
        if let Some(signal) = step.signal {
            // The compact table stays compatible with historical checkpoints.
            // Only an interactive replay needs a browsable evidence stream.
            if let Some(table) = &mut self.audit {
                self.signals.push(Signal {
                    ts: signal.ts,
                    visible_at: signal.visible_at,
                    side: signal.side,
                    allowed: signal.allowed,
                    estimate: None,
                    evidence: None,
                })?;
                table.push(Audit {
                    ts: signal.ts,
                    signal,
                })?;
                self.audit_rows += 1;
                if self.audit_rows == 128 {
                    table.flush()?;
                    self.audit_rows = 0;
                }
            } else {
                self.signals.push(signal)?;
            }
        }
        for order in step.orders {
            self.orders.push(order)?;
        }
        for order_id in step.cancelled {
            self.cancelled.push(Cancelled {
                order_id,
                ts: step.point.ts,
                visible_at: step.point.visible_at,
            })?;
        }
        Ok(())
    }

    pub fn finish(mut self, dest: &Path) -> Result<()> {
        self.trades.finish()?;
        self.equity.finish()?;
        self.signals.finish()?;
        if let Some(table) = self.audit {
            table.finish()?;
        }
        self.orders.finish()?;
        self.cancelled.finish()?;
        if let Some(last) = self.last
            && self.preview.equity.last() != Some(&last)
        {
            self.preview.equity.push(last);
        }
        write_json(&dest.join("preview.json"), &self.preview)
    }
}

// One allowlist for manifests, HTTP downloads and portable backups. Older
// reports are still valid without the optional decision evidence table.
pub(crate) fn is_report_file(name: &str) -> bool {
    FILES.contains(&name)
        || matches!(
            name,
            "manifest.json" | "evidence.parquet" | "execution.jsonl"
        )
}

const FILES: [&str; 9] = [
    "job.json",
    "summary.json",
    "preview.json",
    "checkpoint.json",
    "trades.parquet",
    "equity.parquet",
    "orders.parquet",
    "signals.parquet",
    "cancelled.parquet",
];

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub engine_version: String,
    pub strategy_sha256: String,
    pub tape_sha256: String,
    pub order_of_events: String,
    pub rounding: String,
    pub files: BTreeMap<String, String>,
}

pub(super) fn manifest(dir: &Path, s: &Summary) -> Result<()> {
    let mut files: BTreeMap<String, String> = FILES
        .iter()
        .map(|n| Ok((n.to_string(), hash_file(&dir.join(n))?)))
        .collect::<Result<_>>()?;
    if dir.join("evidence.parquet").is_file() {
        files.insert(
            "evidence.parquet".into(),
            hash_file(&dir.join("evidence.parquet"))?,
        );
    }
    let calibrated = dir.join("execution.jsonl").is_file();
    if calibrated {
        files.insert(
            "execution.jsonl".into(),
            hash_file(&dir.join("execution.jsonl"))?,
        );
    }
    let mut m=Manifest {format:"quantxzemo.report.v1".into(),engine_version:ENGINE_VERSION.into(),
        strategy_sha256:s.strategy_sha256.clone(),tape_sha256:s.tape_sha256.clone(),files,
        order_of_events:"UTC seconds: visible receipts, funding, mark, signal, protective exits, increases. Fill at next eligible open.".into(),
        rounding:"Integer lots, buy ticks ceil, sell ticks floor, USDT postings rounded to 8 decimals. No forced terminal fill.".into()};
    if calibrated {
        m.order_of_events="UTC. Settlements, marks, aggregate receipts, staged decisions and confirmed passive fills. See execution.jsonl for subsecond receipts.".into();
        m.rounding="Integer lots, adverse market ticks, outward limit ticks, unrounded cash transfers. No forced terminal fill.".into();
    }
    write_json(&dir.join("manifest.json"), &m)
}

pub fn verify(dir: &Path) -> Result<Manifest> {
    let m: Manifest = read_json(&dir.join("manifest.json"))?;
    let extra = ["evidence.parquet", "execution.jsonl"];
    ensure!(
        m.files.contains_key("execution.jsonl") == dir.join("execution.jsonl").is_file(),
        "执行流水与校验清单不符"
    );
    ensure!(
        m.format == "quantxzemo.report.v1"
            && m.files.len()
                == FILES.len() + extra.iter().filter(|n| m.files.contains_key(**n)).count(),
        "报告清单版本或文件数量不符"
    );
    for n in FILES
        .into_iter()
        .chain(extra.into_iter().filter(|k| m.files.contains_key(*k)))
    {
        ensure!(
            m.files.get(n) == Some(&hash_file(&dir.join(n))?),
            "报告校验失败 {n}"
        );
    }
    Ok(m)
}
