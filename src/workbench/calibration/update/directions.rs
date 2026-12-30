//! Chart directions are recomputed from observations. Only the decision
//! clock can make a confirmed marker visible.
use super::Signals;
use crate::learning::{release::Projection, runner::Sink, screen::Impulse};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const LIMIT: usize = 50_000;
pub(super) const HEAD_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) struct Point {
    pub ts: f64,
    pub pulse: i64,
    pub side: i8,
    pub price: f64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct History {
    pub(super) since: i64,
    rows: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) replay: Vec<Replayed>,
}

/// Only the independent historical cursor produces these ranges. A range
/// records completed observations even if zero admissions occurred.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Replayed {
    pub start: i64,
    pub end: i64,
    pub seconds: u32,
    pub marks: u32,
    pub prints: bool,
}
impl History {
    pub(super) fn new(since: i64) -> Self {
        Self {
            since,
            rows: vec![],
            replay: vec![],
        }
    }

    pub(super) fn trim(&mut self, before: i64) {
        self.since = self.since.max(before);
        let first = self.rows.partition_point(|p| p.ts < self.since as f64);
        self.rows.drain(..first);
        self.replay.retain(|r| r.end > self.since);
        if let Some(r) = self.replay.first_mut() {
            r.start = r.start.max(self.since);
        }
    }

    pub(super) fn covered(&mut self, mut r: Replayed) {
        r.start = r.start.max(self.since);
        if r.start >= r.end {
            return;
        }
        if let Some(prev) = self.replay.last_mut()
            && prev.end == r.start
            && prev.seconds == r.seconds
            && prev.marks == r.marks
            && prev.prints == r.prints
        {
            prev.end = r.end;
        } else {
            self.replay.push(r);
        }
    }
    pub(super) fn checked(&self, base: i64, at: i64) -> Result<&[Point]> {
        ensure!(
            self.since >= base && self.since <= at && self.rows.len() <= LIMIT,
            "增量信号边界无效"
        );
        let mut prior = self.since as f64;
        for row in &self.rows {
            ensure!(
                row.ts >= prior
                    && row.ts <= at as f64
                    && matches!(row.side, -1 | 1)
                    && (1e-12..=1e12).contains(&row.price)
                    && row.pulse > 0
                    && row.pulse as f64 <= row.ts,
                "增量信号记录无效"
            );
            prior = row.ts;
        }
        Ok(&self.rows)
    }
    fn record(&mut self, row: Point) {
        if row.ts < self.since as f64 {
            return;
        }
        // The learner can report the same open reference at every sample,
        // and opposite sides can settle out of order.
        let Err(at) = self.rows.binary_search_by(|p| {
            p.ts.total_cmp(&row.ts)
                .then(p.pulse.cmp(&row.pulse))
                .then(p.side.cmp(&row.side))
        }) else {
            return;
        };
        self.rows.insert(at, row);
        if self.rows.len() > LIMIT {
            self.trim(self.rows[LIMIT / 10].ts as i64 + 1);
        }
    }
}

pub(super) struct Observer<'a> {
    pub(super) history: Option<&'a mut History>,
    pub(super) recent: &'a mut Signals,
}
impl Sink for Observer<'_> {
    fn changed(&mut self, p: &Projection) -> Result<()> {
        let Some(history) = &mut self.history else {
            return Ok(());
        };
        history.record(Point {
            ts: p.start,
            pulse: p.order.pulse.at,
            side: p.order.side,
            price: p.order.price,
        });
        Ok(())
    }
    fn decision(&mut self, p: Projection) -> Result<()> {
        self.changed(&p)
    }
    fn signal(&mut self, s: &Impulse) {
        self.recent.signal(s);
    }
}

#[derive(Clone)]
pub(crate) struct Query {
    pub venue: String,
    pub symbol: String,
    pub profile: Value,
    pub start: i64,
    pub end: i64,
}

impl Query {
    pub(crate) async fn page(
        self,
        db: &crate::storage::Store,
        access: &crate::workspace::Access,
        visible: Option<[i64; 2]>,
    ) -> Result<Value> {
        let view = visible.unwrap_or([self.start, self.end]);
        super::viewport::page(self, db, access, view).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_sides_survive_deduplication_and_trimmed_data_is_not_coverage() -> Result<()> {
        let mut history = History::new(10);
        let point = Point {
            ts: 11.,
            pulse: 10,
            side: 1,
            price: 100.,
        };
        for side in [1, -1, 1, -1] {
            history.record(Point { side, ..point });
        }
        let rows = history.checked(10, 12)?;
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].side, rows[1].side);
        let end = 20 + LIMIT as i64;
        history.covered(Replayed {
            start: 10,
            end,
            seconds: 10,
            marks: 10,
            prints: true,
        });
        for at in 20..end {
            history.record(Point {
                ts: at as f64,
                pulse: at,
                ..point
            });
        }
        assert!(history.since > 10);
        assert_eq!(history.replay[0].start, history.since);
        let kept = history.checked(10, end)?;
        assert!(kept.len() < LIMIT && kept[0].ts >= history.since as f64);
        assert_eq!(kept.last().unwrap().ts, (end - 1) as f64);
        Ok(())
    }
}
