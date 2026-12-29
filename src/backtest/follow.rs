//! A continuous research run has a fixed origin. The seed report stays
//! immutable. A close advances the same replay engine using only the new tail.
use super::{Checkpoint, Settlements, Summary, report::Details, scope, seal};
use crate::{
    ENGINE_VERSION,
    config::Job,
    domain::{Bar, fingerprint},
    engine::{Engine, Step},
    exchange::replay_step,
    market::{CrossClose, archive::Replacement, validate_next},
    storage::Staging,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Persisted atomically with the append. No wall-clock reads in the engine.
#[derive(Serialize, Deserialize)]
pub(crate) struct Head {
    version: String,
    seed: String,
    seed_scope: String,
    pub job: Job,
    pub chain: String,
    engine: Engine,
    settlements: Settlements,
}

/// A journal entry stores exactly the observations and simulated outcomes
/// added since the previous checkpoint. A later export needs no network.
#[derive(Serialize, Deserialize)]
pub(crate) struct Part {
    pub bars: Vec<Bar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signal_bars: Vec<Bar>,
    pub cross: Vec<CrossClose>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_interest: Vec<crate::market::OpenInterest>,
    pub changes: Vec<Replacement>,
    pub steps: Vec<Step>,
}

impl Head {
    pub fn open(seed: &str, mut job: Job, dir: &Path) -> Result<Self> {
        let cp = Checkpoint::load(dir, &job)?;
        ensure!(
            job.data.archive.is_some() && job.data.trade_from.is_some(),
            "自动回测需要固定起点的研究报告"
        );
        // Indicators, linked lookbacks, pending orders and partial fills already
        // belong to the engine. The immutable prefix remains in the seed.
        job.data.warmup_5m.clear();
        job.data.replacements.clear();
        keep_last_link(&mut job);
        Ok(Self {
            version: ENGINE_VERSION.into(),
            seed: seed.into(),
            seed_scope: cp.scope,
            job,
            chain: cp.history,
            engine: cp.engine,
            settlements: cp.settlements,
        })
    }

    pub fn validate(&self, seed: &str, cursor: i64, step: u32) -> Result<()> {
        ensure!(
            matches!(self.version.as_str(), "0.3.0" | ENGINE_VERSION)
                && self.seed == seed
                && self.job.data.interval_secs == step
                && self.engine.last.is_some_and(|b| b.ts == cursor)
                && self.engine.samples > 0,
            "自动回测的引擎、任务或收盘时间与检查点不一致"
        );
        Ok(())
    }

    pub fn advance(&mut self, part: &mut Part) -> Result<Summary> {
        ensure!(
            !part.bars.is_empty() && part.steps.is_empty(),
            "增量行情为空或已经计算"
        );
        let step = self.job.data.interval_secs;
        let last = self.engine.last.context("检查点缺少收盘记录")?;
        let end = part.bars.last().unwrap().ts;
        ensure!(
            part.cross.iter().all(|v| v.ts > last.ts && v.ts <= end),
            "联动数据越过续算区间"
        );
        ensure!(
            part.open_interest
                .iter()
                .all(|v| v.visible() > last.ts && v.visible() <= end),
            "持仓量越过续算区间"
        );
        self.job
            .data
            .open_interest
            .extend_from_slice(&part.open_interest);
        self.job.data.signal_bars = part.signal_bars.clone().into();
        self.job.data.cross.extend_from_slice(&part.cross);
        let plan = self.job.compile()?;
        for &bar in &part.bars {
            validate_next(self.engine.last, bar, step)?;
            ensure!(bar.visible() == bar.ts, "增量行情必须按收盘时间可见");
            let result = replay_step(&mut self.engine, &self.job, &plan, bar)?;
            self.settlements
                .observe(bar.visible(), &self.engine.account.stats);
            part.steps.push(result);
        }
        keep_last_link(&mut self.job);
        // A mutable view has no immutable tape digest. Only a saved report
        // publishes a tape identity after reading all of the frozen inputs.
        let mut summary = Summary::new(&self.job, &plan, &self.engine, last.ts, String::new())?;
        summary.data_version = format!("自动回测 · 截至 {end}");
        Ok(summary)
    }

    pub fn check_origin(&self, job: &Job) -> Result<()> {
        ensure!(
            self.seed_scope == scope(job)?
                && self.job.instrument == job.instrument
                && self.job.data.archive == job.data.archive
                && self.job.data.data_sources == job.data.data_sources,
            "原报告输入与自动回测检查点不符"
        );
        Ok(())
    }

    /// Explicitly freeze an export. Append already-computed records to the
    /// seed's encoded row groups. Never call the decision engine here.
    pub fn publish(
        self,
        job: &Job,
        seed_dir: &Path,
        output: &Path,
        tape: String,
        parts: impl Iterator<Item = Result<Part>>,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<Summary> {
        self.check_scope(job)?;
        let plan = job.compile()?;
        let seed: Summary = crate::storage::read_json(&seed_dir.join("summary.json"))?;
        let mut n = seed.samples;
        let mut last = seed.end;
        let stage = Staging::new(output)?;
        let mut details = Details::new(stage.path(), Some(seed_dir), true, None)?;
        for part in parts {
            let part = part?;
            ensure!(part.steps.len() == part.bars.len(), "续算明细缺失");
            for (step, bar) in part.steps.into_iter().zip(part.bars) {
                last += i64::from(job.data.interval_secs);
                ensure!(
                    bar.ts == last && step.point.ts == last,
                    "续算明细与市场时间不匹配"
                );
                n += 1;
                details.push(n, step)?;
            }
            progress(n)?;
        }
        ensure!(
            self.engine.samples == n && self.engine.last.is_some_and(|b| b.ts == last),
            "续算步数与检查点不符"
        );
        details.finish(stage.path())?;
        let summary = Summary::new(job, &plan, &self.engine, seed.start, tape)?;
        seal(stage.path(), job, &summary, self.engine, self.settlements)?;
        stage.publish(output)?;
        Ok(summary)
    }

    fn check_scope(&self, job: &Job) -> Result<()> {
        ensure!(
            self.seed_scope == scope(job)?,
            "保存报告时策略或起点发生变化"
        );
        Ok(())
    }
}

fn keep_last_link(job: &mut Job) {
    job.data.signal_bars = Default::default();
    crate::market::OpenInterest::trim(&mut job.data.open_interest);
    if let Some(last) = job.data.cross.last().copied() {
        job.data.cross.clear();
        job.data.cross.push(last);
        job.data.cross.shrink_to_fit();
    }
}

pub(crate) fn chain(previous: &str, bytes: &[u8]) -> Result<String> {
    use sha2::{Digest, Sha256};
    fingerprint(&(previous, hex::encode(Sha256::digest(bytes))))
}
