//! A funding observation belongs to an execution contract and a UTC cutoff.
//! Public pricing and signed account cash receipts travel on separate feeds.
//! Neither a missing rate nor an unrelated
//! calendar update is a zero-rate settlement.
use crate::domain::Instrument;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

// All supported linear perpetual markets publish hourly or integer-hour
// schedules. Capture the exposure first, even if the calendar is offline.
// Only the venue adapter can confirm whether a particular hour is payable.
pub(crate) fn boundary(at: i64) -> bool {
    at > 0 && at % 3600 == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub at: i64,
    /// Zero for a simulation or signal model. Never use public pricing for an account.
    pub account_legs: u8,
    /// If one side was credited, the next full statement must still include that exact row.
    pub previous: Option<[u8; 32]>,
    pub need_mark: bool,
    pub expected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Rate {
    pub posted: i64,
    pub value: f64,
    pub mark: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Waiting {
    Calendar,
    Publication,
    History,
    Mark,
    Unavailable,
    Statement,
    Identity,
    Conflict,
}

/// A pseudonymous link to the exact credential revision verified at launch.
/// No private account number, key, signature or account balance is stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub account: String,
    pub revision: i64,
    pub environment: String,
    pub verified: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Proof {
    AccountPush,
    AccountBook,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cash {
    /// Positive for a debit, negative for a credit.
    pub amount: f64,
    pub posted_ms: i64,
    pub rows: u32,
    pub proof: Proof,
    /// The signed GET covered the full settlement hour before it started.
    #[serde(default)]
    pub full_hour: bool,
    pub reference: [u8; 32],
}
impl Cash {
    pub fn complete(&self, req: Request, seen: i64) -> bool {
        // With two sides an account may publish two separate bills or one
        // net bill. Credit the first immediately and recheck the open hour.
        req.account_legs <= 1 || self.rows >= 2 || (self.full_hour && seen >= req.at + 3600)
    }
    pub fn valid(&self, at: i64, seen: i64) -> bool {
        boundary(at)
            && (!self.full_hour || self.proof == Proof::AccountBook && seen >= at + 3600)
            && self.amount.is_finite()
            && self.amount.abs() <= 1e15
            && (1..=100).contains(&self.rows)
            && (at..at + 3600).contains(&self.posted_ms.div_euclid(1000))
            && self.posted_ms.div_euclid(1000) <= seen
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Outcome {
    Published(Rate),
    Streamed(Rate),
    Paid(Cash),
    NotDue,
    Pending(Waiting),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Update {
    pub at: i64,
    pub seen: i64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Notice {
    /// A notification is a trigger for an authenticated read, not a payment.
    Check,
    Settled(Rate),
    Credit(Cash),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pulse {
    pub at: i64,
    pub notice: Notice,
}

impl Outcome {
    pub fn monetary(self) -> bool {
        matches!(self, Self::Published(_) | Self::Streamed(_) | Self::Paid(_))
    }
}
/// Bound to one immutable market and optionally one account identity.
/// The decision engine never receives credentials or raw account streams.
pub(crate) struct Feed {
    pub instrument: Instrument,
    pub binding: Option<Binding>,
    requests: mpsc::UnboundedSender<Request>,
    updates: mpsc::UnboundedReceiver<Update>,
}

pub(crate) struct Worker {
    pub requests: mpsc::UnboundedReceiver<Request>,
    pub updates: mpsc::UnboundedSender<Update>,
}

impl Feed {
    pub fn channel(inst: &Instrument) -> (Self, Worker) {
        let (requests, rx) = mpsc::unbounded_channel();
        let (tx, updates) = mpsc::unbounded_channel();
        (
            Self {
                instrument: inst.clone(),
                binding: None,
                requests,
                updates,
            },
            Worker {
                requests: rx,
                updates: tx,
            },
        )
    }
    pub fn request(&self, r: Request) {
        // If the application is shutting down the durable liability remains
        // in the journal for recovery. Never interrupt a candle on channel IO.
        let _ = self.requests.send(r);
    }
    pub fn next(&mut self) -> Option<Update> {
        self.updates.try_recv().ok()
    }
}

impl Rate {
    pub fn valid(self, venue: &str, at: i64, seen: i64) -> bool {
        let lag = if venue == "gate" { 5 } else { 0 };
        boundary(at)
            && (at..=at + lag).contains(&self.posted)
            && self.posted <= seen
            && (-1.0..=1.0).contains(&self.value)
            && self.mark.is_none_or(|v| v.is_finite() && v > 0.)
    }
}
