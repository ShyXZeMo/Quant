//! Continue an already-verified paper run from closed bars and optional live trades. The
//! exclusive ledger handle is held for the lifetime of the stream.
use super::{ExternalFill, Trader, View, ledger::Persisted};
use crate::{
    config::Job,
    domain::{Bar, fingerprint},
    exchange::replay_step,
    market::{Publications, archive::TapeHash, validate_next},
    strategy::Plan,
};
use anyhow::{Context, Result, ensure};
use sqlx::types::Json;

pub(crate) struct PaperStream {
    trader: Trader,
    image: Persisted,
    digest: TapeHash,
    job: Job,
    plan: Plan,
}
impl Trader {
    /// A cash-only checkpoint must not create a candle, fill, order or
    /// evaluation. No work or disk writes when there is no new receipt.
    pub(super) async fn flush_funding(
        &mut self,
        image: &mut Persisted,
        unit: f64,
        through: i64,
    ) -> Result<()> {
        self.ledger
            .funding
            .account(&mut image.state.account, unit, through)?;
        if self.ledger.funding.dirty() {
            let _guard = self.store.execution_guard().await?;
            self.ledger.stream(image, &self.view(image), &[]).await?;
        }
        Ok(())
    }
    /// Journal every action. Quiet pulses only need a periodic checkpoint
    /// for the operator, not 432,000 ledger rows per day.
    pub(super) async fn record_trade(
        &self,
        image: &Persisted,
        bar: Bar,
        step: crate::engine::Step,
        fills: Vec<ExternalFill>,
        previous: Option<i64>,
    ) -> Result<()> {
        let quiet = step.signal.is_none()
            && step.orders.is_empty()
            && step.cancelled.is_empty()
            && fills.is_empty();
        if quiet && previous.is_some_and(|t| t / 1000 == bar.ts) && !self.ledger.funding.dirty() {
            return Ok(());
        }
        let _guard = self.store.execution_guard().await?;
        if quiet {
            self.ledger.stream(image, &self.view(image), &[]).await
        } else {
            self.ledger
                .stream(image, &self.view(image), &[(bar, step, fills)])
                .await
        }
    }
    pub(super) fn scope(&self, job: &Job) -> Result<String> {
        fingerprint(&(
            job.decision_version()?,
            &self.key,
            &job.strategy,
            &job.instrument,
            &job.simulation,
            job.data.interval_secs,
        ))
    }

    pub(crate) async fn into_stream(self, mut job: Job, until: i64) -> Result<PaperStream> {
        ensure!(
            self.key.environment == "paper"
                && job.data.references.is_empty()
                && job.data.events.is_empty(),
            "跟随行情仅支持单一交易合约的本地模拟"
        );
        let root = self
            .store
            .archive_root(&self.key.workspace, job.data.archive.as_deref())?;
        job.load_signals(&root)?;
        let plan = job.compile()?;
        let last = self.ledger.previous().await?.and_then(|p| p.state.last);
        if last.is_none_or(|b| b.ts <= until) {
            self.run(&job, None).await?;
        }
        let mut image = self.ledger.previous().await?.context("模拟账本未初始化")?;
        ensure!(
            image.scope == self.scope(&job)? && image.paused_at.is_none(),
            "模拟配置有变更或需要先核对账本"
        );
        if !job.data.cross.is_empty()
            || !job.data.open_interest.is_empty()
            || job.data.data_sources.is_some()
        {
            ensure!(
                image.events == Publications::default().through(&job, until)?,
                "模拟账本的联动行情与回测快照不一致"
            );
        }
        let mut digest = TapeHash::default();
        let mut previous = None;
        let mut n = 0;
        let mut verified = false;
        let mut cursor = 0_i64;
        loop {
            let page: Vec<(i64,Json<Bar>)> =
                sqlx::query_as("SELECT ts,bar FROM decisions WHERE ts>? AND json_type(step,'$.observed_ms') IS NULL ORDER BY ts LIMIT 2048")
                    .bind(cursor)
                    .fetch_all(&self.ledger.db)
                    .await?;
            if page.is_empty() {
                break;
            }
            for (key, Json(bar)) in page {
                cursor = key;
                validate_next(previous, bar, job.data.interval_secs)?;
                digest.push(bar);
                if bar.ts == until {
                    let id = digest.id(&job.instrument, job.data.interval_secs)?;
                    ensure!(
                        job.data.archive.as_ref() == Some(&id),
                        "账本起始行情与回测快照不一致"
                    );
                    verified = true;
                }
                previous = Some(bar);
                n += 1;
            }
        }
        ensure!(
            verified
                && n == image.state.samples
                && previous == image.state.last
                && image.history == digest.hex(),
            "账本历史不一致，已停止模拟"
        );
        image.state.explain = true;
        Ok(PaperStream {
            trader: self,
            image,
            digest,
            job,
            plan,
        })
    }
}
impl PaperStream {
    pub(crate) fn risk_only(&mut self, blocked: bool) {
        self.image.state.set_risk_only(blocked);
    }
    pub(crate) async fn flush_funding(&mut self, through: i64) -> Result<()> {
        self.trader
            .flush_funding(&mut self.image, self.job.instrument.units(), through)
            .await
    }
    pub(crate) fn use_funding(&mut self, feed: crate::market::funding::Feed) -> Result<()> {
        self.trader.ledger.funding.connect(&self.trader.key, feed)
    }
    pub fn last(&self) -> i64 {
        self.image.state.last.expect("verified history").ts
    }
    pub(crate) fn append_interest(&mut self, rows: Vec<crate::market::OpenInterest>) -> Result<()> {
        crate::market::OpenInterest::append(&mut self.job.data.open_interest, rows)
    }
    pub(crate) fn set_signals(&mut self, rows: Vec<Bar>) {
        self.job.data.signal_bars = rows.into();
    }
    pub(crate) fn set_cross(&mut self, rows: Vec<crate::market::CrossClose>) {
        self.job.data.cross = rows;
    }
    pub fn job(&self) -> &Job {
        &self.job
    }
    pub fn view(&self) -> View {
        self.trader.view(&self.image)
    }

    pub async fn trade(&mut self, bar: Bar, ms: i64) -> Result<()> {
        self.trader.ledger.funding.account(
            &mut self.image.state.account,
            self.job.instrument.units(),
            ms / 1000,
        )?;
        let old = self.image.state.evaluated_ms;
        // Never fill at the open of a sample that preceded the signal.
        let fills = crate::exchange::simulate_at(
            &self.image.state.account,
            &self.job,
            bar,
            bar.ts,
            bar.close,
        )?;
        let step = self
            .image
            .state
            .intrabar(&self.job, &self.plan, bar, ms, &fills)?;
        let external = fills
            .into_iter()
            .map(|receipt| ExternalFill {
                id: format!("paper_tick_{}_{ms}", receipt.order_id),
                receipt,
            })
            .collect();
        self.trader
            .record_trade(&self.image, bar, step, external, old)
            .await
    }
    pub async fn append(&mut self, rows: &[Bar]) -> Result<()> {
        let mut decisions = Vec::with_capacity(256);
        for (i, &bar) in rows.iter().enumerate() {
            let unit = self.job.instrument.units();
            self.trader
                .ledger
                .funding
                .account(&mut self.image.state.account, unit, bar.ts)?;
            self.image.state.explain = i + 1 == rows.len();
            let step = if self.image.state.evaluated_ms.is_some() {
                let fills = crate::exchange::simulate_at(
                    &self.image.state.account,
                    &self.job,
                    bar,
                    bar.ts,
                    bar.close,
                )?;
                self.image
                    .state
                    .advance(&self.job, &self.plan, bar, &fills)?
            } else {
                replay_step(&mut self.image.state, &self.job, &self.plan, bar)?
            };
            self.trader
                .ledger
                .funding
                .capture_account(&self.image.state.account, unit, bar);
            let external = step
                .fills
                .iter()
                .map(|f| ExternalFill {
                    id: format!("paper_{}_{}", f.order_id, bar.ts),
                    receipt: super::Receipt {
                        order_id: f.order_id,
                        at: f.at,
                        visible_at: f.visible_at,
                        lots: f.lots,
                        price: f.price,
                        fee: f.fee,
                    },
                })
                .collect::<Vec<_>>();
            self.digest.push(bar);
            let boundary = i + 1 == rows.len()
                || !external.is_empty()
                || !step.orders.is_empty()
                || !step.cancelled.is_empty()
                || decisions.len() >= 255;
            decisions.push((bar, step, external));
            if boundary {
                self.image.history = self.digest.hex();
                let _guard = self.trader.store.execution_guard().await?;
                self.trader
                    .ledger
                    .stream(&self.image, &self.view(), &decisions)
                    .await?;
                decisions.clear();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{market::archive, storage::Store, strategy::Timing};

    fn partial(ts: i64, close: f64, volume: f64) -> Bar {
        Bar {
            ts,
            open: 100.,
            high: close.max(100.),
            low: close.min(100.),
            close,
            volume,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn two_prices_in_one_second_commit_once_and_resume_the_closed_prefix() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let db = Store::open(folder.path()).await?;
        let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
        job.strategy.period_secs = 180;
        job.strategy.timing = Timing::Intrabar;
        job.strategy.first = true;
        job.strategy.warmup = 1;
        job.strategy.clean_warmup = 0;
        job.data.bars.truncate(3);
        let anchor = job.data.bars.last().unwrap().ts;
        job.data.trade_from = Some(anchor);
        let bars = std::mem::take(&mut job.data.bars);
        let id = archive::create(
            &db.workspace("test").join("inputs"),
            &job.instrument,
            60,
            bars.into_iter().map(Ok),
        )?
        .id;
        job.data.archive = Some(id);
        let start = async || -> Result<_> {
            Trader::open(&db, "test", "tickpaper", &job, false, false)
                .await?
                .into_stream(job.clone(), anchor)
                .await
        };
        let mut paper = start().await?;
        let before = paper.view();
        let initial_orders = paper.image.state.orders;
        let ms = anchor * 1000 + 100;
        paper.trade(partial(anchor, 101., 1.), ms).await?;
        assert_eq!(paper.view().long_lots, 0);
        assert_eq!(paper.image.state.orders, initial_orders + 1);
        paper.trade(partial(anchor, 102., 2.), ms + 200).await?;
        assert_eq!(paper.view().long_lots, 3);
        assert_eq!(paper.image.state.orders, initial_orders + 1);
        assert_eq!(paper.view().fills, before.fills + 1);
        assert_eq!(paper.image.state.samples, 3);
        assert_eq!(paper.last(), anchor);
        assert!(
            paper
                .trade(partial(anchor, 103., 3.), ms + 200)
                .await
                .is_err()
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM decisions WHERE json_extract(step,'$.observed_ms') IS NOT NULL",
        )
        .fetch_one(&paper.trader.ledger.db)
        .await?;
        assert_eq!(count, 2);
        drop(paper);
        let mut resumed = start().await?;
        assert_eq!(resumed.last(), anchor);
        assert_eq!(resumed.view().long_lots, 3);
        assert!(
            resumed
                .trade(partial(anchor, 103., 3.), ms + 200)
                .await
                .is_err()
        );
        resumed.append(&[partial(anchor + 60, 102., 9.)]).await?;
        drop(resumed);
        let reopened = start().await?;
        assert_eq!(reopened.last(), anchor + 60);
        assert_eq!(reopened.image.state.last.unwrap().volume, 9.);
        assert_eq!(reopened.image.state.samples, 4);
        assert_eq!(reopened.view().fills, before.fills + 1);
        assert_eq!(reopened.image.state.orders, initial_orders + 1);
        Ok(())
    }
}
