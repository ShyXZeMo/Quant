//! A batch has one frozen market history per venue. Account overrides are
//! limited to sizing, capital and leverage, so they never affect warm-up.
use super::{Access, Research, Source, Store};
use crate::{
    config::{Job, Simulation},
    strategy::Strategy,
};
use anyhow::Result;
use std::collections::HashMap;

pub(super) struct BatchInputs<'a> {
    db: &'a Store,
    access: &'a Access,
    tapes: HashMap<String, Job>,
    ids: HashMap<String, String>,
}

impl<'a> BatchInputs<'a> {
    pub async fn open(
        db: &'a Store,
        access: &'a Access,
        original: Research,
        id: String,
    ) -> Result<Self> {
        let job = db.job_snapshot(access, &id).await?;
        let key = original.key()?;
        Ok(Self {
            db,
            access,
            tapes: HashMap::from([(original.exchange, job)]),
            ids: HashMap::from([(key, id)]),
        })
    }

    pub async fn resolve(
        &mut self,
        run: Research,
        strategy: Strategy,
        simulation: Simulation,
    ) -> Result<String> {
        let key = run.key()?;
        if let Some(id) = self.ids.get(&key) {
            return Ok(id.clone());
        }
        let (db, access) = (self.db, self.access);
        // A new venue may require years of history. Queue it immediately.
        // The worker also reuses the same venue tape for sibling accounts.
        if run.source == "public" && !self.tapes.contains_key(&run.exchange) {
            let id = db.reserve_research(access, &run, true).await?;
            self.ids.insert(key, id.clone());
            return Ok(id);
        }
        if let Some(id) = run.matching(db, access).await?
            && db
                .job(access, &id)
                .await?
                .is_some_and(|j| j.market.is_none_or(|m| m.phase.is_none()))
        {
            let prior = db.job_snapshot(access, &id).await?;
            // Public history may be corrected after a run. Matching calendar
            // dates alone do not imply identical candles or trading increments.
            if self.tapes.get(&run.exchange).is_none_or(|job| {
                job.instrument == prior.instrument
                    && job.data.archive == prior.data.archive
                    && job.data.warmup_5m == prior.data.warmup_5m
                    && job.data.cross == prior.data.cross
                    && job.data.signal_bars == prior.data.signal_bars
                    && job.data.data_sources == prior.data.data_sources
                    && job.data.aggregate_exchanges == prior.data.aggregate_exchanges
                    && job.data.open_interest == prior.data.open_interest
            }) {
                self.tapes.entry(run.exchange).or_insert(prior);
                self.ids.insert(key, id.clone());
                return Ok(id);
            }
        }
        let job = if let Some(tape) = self.tapes.get(&run.exchange) {
            Job {
                strategy,
                simulation,
                ..tape.clone()
            }
        } else {
            let source = Source::open(db, access, &run.source)?;
            let job = run.prepare(db, access, source).await?;
            self.tapes.insert(run.exchange.clone(), job.clone());
            job
        };
        let id = run.submit_prepared(db, access, job).await?;
        self.ids.insert(key, id.clone());
        Ok(id)
    }
}
