//! One workspace cache and one provenance log for a public historical replay.
//! Mark prices, funding, spot, and account feeds never enter this path.
use crate::{
    domain::{Bar, Instrument},
    market::archive::Replacement,
    workbench::{
        contracts,
        history::cache::{self, Cache},
    },
};
use anyhow::{Context, Result, ensure};
use std::sync::Mutex;

pub(crate) struct History<'a> {
    cache: &'a Cache,
    main: &'a Instrument,
    replacements: Mutex<Vec<Replacement>>,
}

impl<'a> History<'a> {
    pub(super) fn new(cache: &'a Cache, main: &'a Instrument) -> Self {
        Self {
            cache,
            main,
            replacements: Mutex::default(),
        }
    }

    pub(crate) async fn bars(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
    ) -> Result<Vec<Bar>> {
        self.load(inst, step, from, to, |_, _| {}).await
    }

    pub(super) async fn primary(
        &self,
        base: u32,
        step: u32,
        from: i64,
        start: i64,
        to: i64,
        p: &crate::jobs::Preparation,
    ) -> Result<Vec<Bar>> {
        let mut rows = self.bars(self.main, base, from, start).await?;
        let factor = u64::from(step / base);
        rows.extend(
            self.load(self.main, base, start, to, |reused, total| {
                p.add(reused / factor, total / factor - reused / factor);
            })
            .await?,
        );
        Ok(rows)
    }

    async fn load(
        &self,
        inst: &Instrument,
        step: u32,
        from: i64,
        to: i64,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<Vec<Bar>> {
        ensure!(from <= to, "公开历史行情区间倒序");
        if from == to {
            return Ok(Vec::new());
        }
        // The live auxiliary reader only needs a symbol and a volume factor.
        // Persist under the real contract specification shared by all readers.
        let peer;
        let instrument = if self.main.exchange == inst.exchange && self.main.symbol == inst.symbol {
            self.main
        } else {
            peer = contracts::instrument(inst.exchange.parse()?, &inst.symbol).await?;
            &peer
        };
        let mut at = from;
        let mut changes = vec![];
        let mut rows = vec![];
        while at < to {
            let end = (at + 30 * 86400).min(to);
            let (part, cached) = self
                .cache
                .bars(instrument, step, at, end, &mut changes)
                .await?;
            progress(cached, part.len() as u64);
            rows.extend(part);
            at = end;
        }
        self.replacements
            .lock()
            .ok()
            .context("历史补源记录不可用")?
            .extend(changes);
        Ok(rows)
    }

    pub(super) fn finish(self) -> Result<Vec<Replacement>> {
        let mut changes = self
            .replacements
            .into_inner()
            .ok()
            .context("历史补源记录不可用")?;
        cache::coalesce(&mut changes);
        Ok(changes)
    }
}
