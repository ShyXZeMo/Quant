//! The reference graph is transient and has no broker. It takes the same
//! cutoff as the execution account but always uses the signal venue.
use crate::{
    learning::runner::{Cursor, FundingSnapshot, Pipeline},
    market::funding::{Feed, Outcome, Request, Update, boundary},
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::workbench::calibration::update) struct Financing {
    pub(super) market: Option<crate::domain::Instrument>,
    pub(super) feed: Option<Feed>,
    pending: BTreeMap<i64, (f64, FundingSnapshot)>,
    ready: Vec<Update>,
    pub(super) warm: BTreeMap<i64, f64>,
}
impl Financing {
    pub(super) fn count(&self) -> usize {
        self.pending.len()
    }
    pub(in crate::workbench::calibration::update) fn observe(
        &mut self,
        cursor: &mut Cursor,
        p: &Pipeline,
        at: i64,
        mark: f64,
    ) {
        self.apply(cursor, at);
        if boundary(at) && !self.pending.contains_key(&at) {
            if let Some(value) = self.warm.remove(&at) {
                cursor.fund(p, at as f64, cursor.funding + mark * value);
            } else if let Some(feed) = &self.feed
                && let Some(held) = cursor.funding_snapshot(p, at)
            {
                self.pending.insert(at, (mark, held));
                feed.request(Request {
                    account_legs: 0,
                    previous: None,
                    at,
                    expected: false,
                    need_mark: false,
                });
            }
        }
    }
    pub(super) fn apply(&mut self, cursor: &mut Cursor, at: i64) {
        let Some(feed) = &mut self.feed else { return };
        while let Some(update) = feed.next() {
            if !matches!(update.outcome, Outcome::Pending(_)) {
                self.ready.push(update);
            }
        }
        self.ready.retain(|item| {
            if item.seen > at {
                return true;
            }
            match item.outcome {
                Outcome::Published(rate) | Outcome::Streamed(rate)
                    if rate.valid(&feed.instrument.exchange, item.at, item.seen) =>
                {
                    if let Some((price, snapshot)) = self.pending.remove(&item.at) {
                        cursor.settle_snapshot(snapshot, price * rate.value);
                    }
                }
                Outcome::NotDue => {
                    self.pending.remove(&item.at);
                }
                _ => {
                    feed.request(Request {
                        account_legs: 0,
                        previous: None,
                        at: item.at,
                        expected: true,
                        need_mark: false,
                    });
                }
            }
            false
        });
    }
}
