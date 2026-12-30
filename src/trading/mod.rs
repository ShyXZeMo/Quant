//! Both simulated and venue-confirmed decisions use the same durable journal.
pub(crate) mod connected;
mod ledger;
pub(crate) use ledger::{Book as LayeredBook, funding_updates, simulated_receipts};
mod recording;
mod stream;

use crate::{
    backtest,
    config::Job,
    domain::Bar,
    engine::{Engine, Receipt},
    exchange::simulate,
    market::{Publications, archive::TapeHash},
    storage::Store,
};
use anyhow::{Context, Result, bail, ensure};
use ledger::{Ledger, Persisted};
pub use recording::{Batch, ExternalFill, Recording, Status};
use serde::{Deserialize, Serialize};

use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, FromRow)]
pub struct Identity {
    pub workspace: String,
    pub account: String,
    pub exchange: String,
    pub environment: String,
    pub symbol: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct View {
    #[serde(flatten)]
    pub key: Identity,
    pub state: String,
    pub samples: u64,
    pub last_ts: Option<i64>,
    pub cash: f64,
    pub fills: u64,
    pub pending: usize,
    pub long_lots: i64,
    pub short_lots: i64,
}

pub struct Trader {
    store: Store,
    key: Identity,
    ledger: Ledger,
}

impl Trader {
    pub async fn open(
        store: &Store,
        workspace: &str,
        account: &str,
        job: &Job,
        recorded: bool,
        acknowledge: bool,
    ) -> Result<Self> {
        ensure!(
            acknowledge || !store.root.join("TRADING_DISABLED").try_exists()?,
            "恢复目录默认禁用执行。先核对模拟账本，确认后为此次模拟指定 --acknowledge-restore"
        );
        job.compile()?;
        let key = Identity {
            workspace: workspace.into(),
            account: account.into(),
            exchange: job.instrument.exchange.to_ascii_lowercase(),
            environment: if recorded { "recorded" } else { "paper" }.into(),
            symbol: job.instrument.symbol.clone(),
        };
        let ledger = Ledger::open(store, &key).await?;
        Ok(Self {
            store: store.clone(),
            key,
            ledger,
        })
    }

    fn view(&self, image: &Persisted) -> View {
        let e = &image.state;
        let [long_lots, short_lots] = e.exposure();
        let state = if image.paused_at.is_some() {
            "待对账"
        } else if e.account.liquidating {
            "维持保证金限制"
        } else if e.account.paused {
            "暂停新增"
        } else {
            "已同步"
        };
        View {
            key: self.key.clone(),
            state: state.into(),
            samples: e.samples,
            last_ts: e.last.map(|b| b.ts),
            cash: e.account.cash,
            fills: e.account.stats.fills,
            pending: e.account.orders().count(),
            long_lots,
            short_lots,
        }
    }

    async fn pause(&self, image: &mut Persisted, ts: i64) -> Result<()> {
        image.paused_at = Some(ts);
        let _guard = self.store.execution_guard().await?;
        self.ledger.commit(image, &self.view(image), &[]).await
    }

    async fn reconcile(
        &self,
        image: &Persisted,
        bar: Bar,
        batch: &Batch,
        job: &Job,
    ) -> Result<Vec<ExternalFill>> {
        ensure!(batch.status != Status::Unknown, "执行回执未知");
        ensure!(
            image.paused_at.is_none() || batch.status == Status::Reconciled,
            "未完成对账，需要实际持仓和所有剩余委托"
        );
        let fills = batch.unseen(&self.ledger.db).await?;
        let mut actual = image.state.account.clone();
        for row in &fills {
            actual.apply(job, &row.receipt, bar.visible())?;
        }
        batch.reconcile(&actual)?;
        Ok(fills)
    }

    pub async fn run(&self, job: &Job, recording: Option<&Recording>) -> Result<View> {
        ensure!(
            recording.is_some() == (self.key.environment == "recorded"),
            "执行环境与回执来源不匹配"
        );
        ensure!(
            self.key.exchange == job.instrument.exchange.to_ascii_lowercase()
                && self.key.symbol == job.instrument.symbol,
            "账本合约发生变化"
        );
        if let Some(tape) = recording {
            tape.validate()?;
        }
        let plan = job.compile()?;
        let scope = self.scope(job)?;
        let root = self
            .store
            .archive_root(&self.key.workspace, job.data.archive.as_deref())?;
        let loaded = job.with_signals(&root)?;
        let job = loaded.as_ref();
        let (total, bars) = backtest::source(job, &root)?;
        let mut digest = TapeHash::default();
        let mut events = Publications::default();
        let mut image = match self.ledger.previous().await? {
            Some(p) => {
                ensure!(
                    p.scope == scope,
                    "账本绑定的配置或执行版本不一致，请使用新的模拟账户"
                );
                ensure!(p.state.samples <= total, "输入短于执行账本，拒绝回退");
                let cutoff = p.state.last.map_or(-1, |b| b.visible());
                ensure!(
                    p.events == events.through(job, cutoff)?,
                    "旧事件已被修订，账本不能倒退"
                );
                p
            }
            None => Persisted {
                scope,
                state: Engine::new(job, &plan),
                history: digest.hex(),
                events: events.through(job, -1)?,
                paused_at: None,
            },
        };
        let skip = image.state.samples;
        if let (Some(tape), Some(last)) = (recording, image.state.last) {
            tape.verify_prefix(&self.ledger.db, last.ts).await?;
        }
        let mut decisions = Vec::with_capacity(if recording.is_some() { 1 } else { 256 });
        for (index, row) in bars.enumerate() {
            let bar = row?;
            digest.push(bar);
            if index < skip as usize {
                if index + 1 == skip as usize {
                    ensure!(
                        digest.hex() == image.history && image.state.last == Some(bar),
                        "已处理行情发生修订，拒绝重放到账本"
                    );
                }
                continue;
            }
            let external = if let Some(tape) = recording {
                let Some(batch) = tape.at(bar.ts) else {
                    self.pause(&mut image, bar.ts).await?;
                    bail!("缺少 {} 回执或模拟断网，已冻结，等待对账", bar.ts);
                };
                match self.reconcile(&image, bar, batch, job).await {
                    Ok(fills) => fills,
                    Err(err) => {
                        self.pause(&mut image, bar.ts).await?;
                        return Err(err.context("已冻结，未重新发送委托"));
                    }
                }
            } else {
                simulate(&image.state.account, job, bar)?
                    .into_iter()
                    .map(|receipt| ExternalFill {
                        id: format!("paper_{}_{}", receipt.order_id, bar.ts),
                        receipt,
                    })
                    .collect()
            };
            let fills: Vec<Receipt> = external.iter().map(|r| r.receipt.clone()).collect();
            image.state.explain = index as u64 + 1 == total;
            let decision = image.state.advance(job, &plan, bar, &fills)?;
            // A recorded receipt and a new intent must be durable before
            // advancing. Empty simulation ticks can share one transaction.
            let boundary = recording.is_some()
                || !external.is_empty()
                || !decision.orders.is_empty()
                || !decision.cancelled.is_empty()
                || decisions.len() >= 255
                || index as u64 + 1 == total;
            decisions.push((bar, decision, external));
            if boundary {
                image.history = digest.hex();
                image.events = events.through(job, bar.visible())?;
                image.paused_at = None;
                let _guard = self.store.execution_guard().await?;
                self.ledger
                    .commit(&image, &self.view(&image), &decisions)
                    .await
                    .context("模拟账本未提交，请重启后从最后已确认时点继续")?;
                decisions.clear();
            }
        }
        if let Some(id) = &job.data.archive {
            ensure!(
                digest.id(&job.instrument, job.data.interval_secs)? == *id,
                "行情内容与归档版本不一致"
            );
        }
        Ok(self.view(&image))
    }
}
