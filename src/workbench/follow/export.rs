//! A user can pin a continuous result as a normal, replayable research report.
//! The queue owns admission, cancellation, backup and publication as usual.
use super::{
    Research, cache,
    journal::{self, Journal},
};
use crate::{
    backtest::{self, Summary, follow::Head},
    config::Job,
    jobs::{Lease, Preparation},
    market::archive,
    storage::{Store, read_json},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use sqlx::FromRow;
use std::path::PathBuf;

#[derive(FromRow)]
struct Pinned {
    seed: String,
    state: Vec<u8>,
    state_hash: String,
    tape_hash: Option<String>,
    metadata: String,
}

pub(crate) struct Export {
    db: Store,
    dir: PathBuf,
    pin: Pinned,
}

pub(crate) async fn get(db: &Store, lease: &Lease) -> Result<Option<Export>> {
    let pin: Option<Pinned> = sqlx::query_as(
        "SELECT e.seed,e.state,e.state_hash,e.tape_hash,d.metadata
        FROM desk_follow_exports e JOIN desk_runs d ON d.job_id=e.job_id
        WHERE e.job_id=? AND d.workspace=?",
    )
    .bind(&lease.id)
    .bind(&lease.workspace)
    .fetch_optional(&db.app)
    .await?;
    let Some(pin) = pin else { return Ok(None) };
    let a = Access {
        workspace: lease.workspace.clone(),
        role: "viewer".into(),
    };
    let dir = db
        .report_path(&a, &pin.seed)
        .await?
        .context("找不到自动回测的首份报告")?;
    Ok(Some(Export {
        db: db.clone(),
        dir,
        pin,
    }))
}

impl Export {
    fn inputs(&self) -> Result<(Head, Journal)> {
        let run: Research = super::super::report::decode(&self.pin.metadata)?;
        let head = journal::load(
            &self.pin.state,
            &self.pin.state_hash,
            &self.pin.seed,
            run.until,
            run.sample_seconds,
        )?;
        backtest::verify(&self.dir)?;
        let prefix: Summary = read_json(&self.dir.join("summary.json"))?;
        ensure!(
            prefix.start == run.from && prefix.end < run.until,
            "原报告交易区间不符"
        );
        let journal = Journal::new(
            &self.db,
            &self.pin.seed,
            prefix.end,
            run.until,
            prefix.tape_sha256,
            head.chain.clone(),
        );
        Ok((head, journal))
    }

    pub(crate) async fn freeze(
        self,
        workspace: &str,
        progress: &Preparation,
    ) -> Result<(Job, String)> {
        let a = Access {
            workspace: workspace.into(),
            role: "editor".into(),
        };
        let mut job = self.db.job_snapshot(&a, &self.pin.seed).await?;
        let base = self
            .db
            .archive_root(workspace, job.data.archive.as_deref())?;
        let dest = self.db.workspace(workspace).join("inputs");
        progress.phase("writing");
        let completed = progress.clone();
        tokio::task::spawn_blocking(move || {
            let (head, parts) = self.inputs()?;
            head.check_origin(&job)?;
            job.load_signals(&base)?;
            let step = job.data.interval_secs;
            let mut writer = archive::Writer::new(&dest, &job.instrument, step)?;
            let (count, rows) = backtest::source(&job, &base)?;
            writer.extend(rows)?;
            ensure!(writer.digest() == parts.origin(), "原报告行情摘要不符");
            completed.add(count, 0);
            for part in parts {
                let part = part?;
                let added = part.bars.len() as u64;
                writer.extend(part.bars.into_iter().map(Ok))?;
                job.data.signal_bars.append(part.signal_bars);
                job.data.cross.extend(part.cross);
                job.data.open_interest.extend(part.open_interest);
                job.data.replacements.extend(part.changes);
                completed.add(added, 0);
            }
            cache::coalesce(&mut job.data.replacements);
            let changes = job
                .data
                .replacements
                .iter()
                .filter(|r| r.step == step && r.symbol == job.instrument.symbol)
                .cloned()
                .collect();
            let digest = writer.digest();
            let _guard = self.db.write_guard()?;
            let archive = writer.finish_with_replacements(changes)?;
            head.validate(&self.pin.seed, archive.to, step)?;
            job.data.version = format!(
                "{} / {}s / {}",
                job.instrument.exchange,
                step,
                &archive.id[..12]
            );
            crate::workbench::feeds::merge_interest_tag(
                &mut job.data.version,
                &head.job.data.version,
            );
            job.data.archive = Some(archive.id);
            job.data.signal_bars.freeze(&dest, &job.instrument, step)?;
            Ok((job, digest))
        })
        .await?
    }

    pub(crate) fn publish(
        self,
        job: &Job,
        output: &std::path::Path,
        progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<Summary> {
        let (head, parts) = self.inputs()?;
        let tape = self.pin.tape_hash.context("缺少固定行情摘要")?;
        ensure!(
            job.data.archive.as_ref()
                == Some(&crate::domain::fingerprint(&(
                    &job.instrument,
                    job.data.interval_secs,
                    &tape
                ))?),
            "增量归档版本不符"
        );
        head.publish(job, &self.dir, output, tape, parts, progress)
    }
}
