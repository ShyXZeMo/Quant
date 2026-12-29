//! Source-specific clocks advance independently. Only the prefix that could have
//! been observed is used for decisions and continuation fingerprints.
use super::archive::TapeHash;
use crate::{
    config::Job,
    domain::Bar,
    strategy::{Library, Reference, Tracker},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ReferenceClock {
    tracker: Tracker,
    pub ready: bool,
}

impl ReferenceClock {
    pub fn new(lib: &Library) -> Self {
        Self {
            tracker: lib.tracker(),
            ready: false,
        }
    }
    pub fn advance(&mut self, lib: &Library, cfg: &Reference, bars: &[Bar], now: i64) {
        while let Some(&bar) = bars
            .get(self.tracker.count)
            .filter(|&&b| cfg.available_at(b) <= now)
        {
            self.tracker.sample(lib, bar, true);
        }
        let count = self.tracker.count;
        self.ready = count >= cfg.min_bars as usize
            && now - bars[count - 1].ts <= i64::from(cfg.max_age_secs);
    }
    pub fn value(&self, slot: usize) -> Option<f64> {
        if self.ready {
            self.tracker.confirmed()[slot]
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(crate) struct Publications {
    interest: usize,
    oi_digest: Sha256,
    signals: usize,
    signal_digest: Sha256,
    events: usize,
    cross: usize,
    linked: Sha256,
    digest: Sha256,
    streams: Vec<(usize, TapeHash)>,
}

impl Publications {
    pub fn through(&mut self, job: &Job, now: i64) -> Result<String> {
        while let Some(event) = job
            .data
            .events
            .get(self.events)
            .filter(|e| e.visible_at <= now)
        {
            self.digest.update(serde_json::to_vec(event)?);
            self.digest.update([0]);
            self.events += 1;
        }
        while let Some(row) = job.data.cross.get(self.cross).filter(|row| row.ts <= now) {
            self.linked.update(b"cross:");
            self.linked.update(serde_json::to_vec(row)?);
            self.linked.update([0]);
            self.cross += 1;
        }
        let mut digest = self.digest.clone();
        while let Some(row) = job
            .data
            .open_interest
            .get(self.interest)
            .filter(|r| r.visible() <= now)
        {
            self.oi_digest.update(b"oi:");
            self.oi_digest.update(serde_json::to_vec(row)?);
            self.oi_digest.update([0]);
            self.interest += 1;
        }
        if let Some(s) = &job.data.data_sources {
            digest.update(b"inputs.v1:");
            digest.update(serde_json::to_vec(s)?);
            while let Some(bar) = job
                .data
                .signal_bars
                .rows()
                .get(self.signals)
                .filter(|r| r.visible() <= now)
            {
                self.signal_digest.update(serde_json::to_vec(bar)?);
                self.signal_digest.update([0]);
                self.signals += 1;
            }
            digest.update(self.signal_digest.clone().finalize());
        }
        if self.interest > 0 {
            if !job.data.aggregate_exchanges.is_empty() {
                digest.update(b"aggregate_exchanges:");
                digest.update(serde_json::to_vec(&job.data.aggregate_exchanges)?);
            }
            digest.update(self.oi_digest.clone().finalize());
        }
        if self.cross > 0 {
            digest.update(self.linked.clone().finalize());
        }
        self.streams
            .resize_with(job.strategy.references.len(), Default::default);
        for ((count, tape), cfg) in self.streams.iter_mut().zip(&job.strategy.references) {
            let rows = &job.data.references[&cfg.id];
            while let Some(&bar) = rows.get(*count).filter(|&&b| cfg.available_at(b) <= now) {
                tape.push(bar);
                *count += 1;
            }
            digest.update(tape.hex());
        }
        Ok(hex::encode(digest.finalize()))
    }
}
