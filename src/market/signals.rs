//! Short previews and offline fixtures can carry an inline signal tape.
//! Managed research uses the same private Parquet store as the execution
//! tape, so compact backups never acquire another large array of candles.
use super::archive::{self, TapeHash};
use crate::{
    config::Job,
    domain::{Bar, Instrument},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, path::Path};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SignalTape {
    Archive {
        archive: String,
        #[serde(skip)]
        rows: Vec<Bar>,
    },
    Inline(Vec<Bar>),
}
impl Default for SignalTape {
    fn default() -> Self {
        Self::Inline(vec![])
    }
}
impl From<Vec<Bar>> for SignalTape {
    fn from(rows: Vec<Bar>) -> Self {
        Self::Inline(rows)
    }
}
impl SignalTape {
    pub(super) fn is_empty(&self) -> bool {
        matches!(self,Self::Inline(rows) if rows.is_empty())
    }
    pub(super) fn rows(&self) -> &[Bar] {
        match self {
            Self::Inline(rows) | Self::Archive { rows, .. } => rows,
        }
    }
    pub(crate) fn freeze(&mut self, root: &Path, inst: &Instrument, step: u32) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let meta = archive::create(root, inst, step, self.rows().iter().copied().map(Ok))?;
        *self = Self::Archive {
            archive: meta.id,
            rows: vec![],
        };
        Ok(())
    }
    pub(crate) fn append(&mut self, part: Vec<Bar>) {
        match self {
            Self::Inline(rows) | Self::Archive { rows, .. } => rows.extend(part),
        }
    }
    pub(super) fn validate(&self) -> Result<()> {
        if let Self::Archive { archive, .. } = self {
            ensure!(
                archive.len() == 64 && archive.bytes().all(|v| v.is_ascii_hexdigit()),
                "无效信号行情摘要"
            );
        }
        Ok(())
    }
}

impl Job {
    pub(crate) fn load_signals(&mut self, root: &Path) -> Result<()> {
        let SignalTape::Archive { archive: id, rows } = &mut self.data.signal_bars else {
            return Ok(());
        };
        if !rows.is_empty() {
            return Ok(());
        }
        let meta = archive::inspect(root, id)
            .context("无法核验独立信号行情归档，请重新回测或恢复完整归档")?;
        let step = self.data.interval_secs;
        ensure!(
            meta.interval_secs == step
                && meta.instrument == self.instrument
                && (1..=1_000_000).contains(&meta.rows),
            "独立信号行情的合约、长度或周期不符"
        );
        let mut digest = TapeHash::default();
        let mut loaded = Vec::with_capacity(meta.rows as usize);
        for b in archive::open(root, &meta)? {
            let b = b?;
            super::validate_next(loaded.last().copied(), b, step)?;
            digest.push(b);
            loaded.push(b);
        }
        ensure!(
            digest.id(&self.instrument, step)? == *id,
            "独立信号行情内容摘要不符"
        );
        *rows = loaded;
        Ok(())
    }
    pub(crate) fn with_signals(&self, root: &Path) -> Result<Cow<'_, Job>> {
        if matches!(&self.data.signal_bars,SignalTape::Archive{rows,..} if rows.is_empty()) {
            let mut job = self.clone();
            job.load_signals(root)?;
            Ok(Cow::Owned(job))
        } else {
            Ok(Cow::Borrowed(self))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backtest;
    use serde_json::json;
    #[test]
    fn signal_tape_is_separate_checked_and_pinned() -> Result<()> {
        let mut job: Job = serde_json::from_str(include_str!("../../examples/rising.json"))?;
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let step = job.data.interval_secs;
        let stock = job.data.bars.clone();
        let plan = Some(serde_json::from_value(
            json!({"price":{"mode":"custom","exchanges":["okx"]}}),
        )?);
        let replay =
            |job: &Job, name: &str| backtest::run(job, root, &root.join(name), None, |_, _| Ok(()));
        let plain = replay(&job, "plain")?;
        job.data.data_sources = plan;
        assert!(job.compile().is_err());
        let altered = stock
            .iter()
            .copied()
            .map(|mut b| {
                b.close = b.low;
                b
            })
            .collect::<Vec<_>>();
        job.data.signal_bars = altered.clone().into();
        let custom = replay(&job, "custom")?;
        assert_eq!(custom.tape_sha256, plain.tape_sha256);
        assert_ne!(custom.signals, plain.signals);
        job.data.archive =
            Some(archive::create(root, &job.instrument, step, stock.iter().copied().map(Ok))?.id);
        job.data.bars.clear();
        job.data.signal_bars.freeze(root, &job.instrument, step)?;
        let path = serde_json::to_value(&job)?;
        let id = path["data"]["signal_bars"]["archive"].as_str().unwrap();
        assert!(!path["data"]["signal_bars"].to_string().contains("close"));
        let job: Job = serde_json::from_value(path.clone())?;
        let check = replay(&job, "archived")?;
        assert_eq!(check.tape_sha256, plain.tape_sha256);
        assert_eq!(check.signals, custom.signals);
        assert_eq!(job.with_signals(root)?.data.signal(stock[0])?, altered[0]);
        let stored: serde_json::Value = crate::storage::read_json(&root.join("archived/job.json"))?;
        assert_eq!(stored["data"]["signal_bars"], path["data"]["signal_bars"]);
        let mut changed = job.clone();
        changed.data.signal_bars = stock.clone().into();
        assert!(
            backtest::run(
                &changed,
                root,
                &root.join("resume"),
                Some(&root.join("archived")),
                |_, _| Ok(())
            )
            .is_err()
        );
        let mut missing = job.clone();
        missing.data.signal_bars = altered[1..].to_vec().into();
        assert!(replay(&missing, "missing").is_err());
        let mut late = job.clone();
        let mut rows = altered;
        rows[0].visible_at = Some(stock[0].ts + 1);
        late.data.signal_bars = rows.into();
        assert!(replay(&late, "late").is_err());
        std::fs::write(root.join(id).join("bars.parquet"), b"modified")?;
        assert!(replay(&job, "corrupt").is_err());
        Ok(())
    }
}
