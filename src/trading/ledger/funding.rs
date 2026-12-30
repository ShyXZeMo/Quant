//! One journal per locked execution identity. Cutoff exposure and the
//! corresponding machine image share one SQLite commit. No exchange access.
use super::Identity;
use crate::{
    domain::{Bar, Instrument, Side},
    engine::{
        Account,
        layered::{Decisions, stream::Portfolio},
        money,
    },
    market::funding::{Binding, Cash, Feed, Outcome, Proof, Request, Update, Waiting, boundary},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqlitePool, types::Json};
use std::{collections::BTreeMap, sync::Mutex};

// The web process only needs a commit notification. Never send a raw
// account event, receipt, key or balance to a browser stream.
static CHANGED: std::sync::LazyLock<tokio::sync::broadcast::Sender<(String, String)>> =
    std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(64).0);

pub(crate) fn funding_updates() -> tokio::sync::broadcast::Receiver<(String, String)> {
    CHANGED.subscribe()
}
pub(super) fn notify(key: &Identity) {
    let _ = CHANGED.send((key.workspace.clone(), key.account.clone()));
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Exposure {
    leg: usize,
    // Opening order for a bar account, signed reference for a basket.
    position: i64,
    units: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<(u64, f64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Snapshot {
    at: i64,
    instrument: Instrument,
    #[serde(default)]
    binding: Option<Binding>,
    #[serde(default)]
    credited: Option<Cash>,
    mark: Option<f64>,
    legs: Vec<Exposure>,
    expected: bool,
    waiting: Option<Waiting>,
}

impl Snapshot {
    fn check(&self, key: &Identity, at: i64) -> Result<()> {
        self.instrument.validate()?;
        ensure!(
            self.instrument.exchange == key.exchange && self.instrument.symbol == key.symbol,
            "资金费市场与执行账户不符"
        );
        ensure!(
            self.binding.is_some() == (key.environment == "recorded")
                && self.credited.is_none_or(|p| self.binding.is_some()
                    && self.legs.len() == 2
                    && self.expected
                    && p.valid(at, at + 3600)
                    && p.proof == Proof::AccountBook)
                && at == self.at
                && boundary(at)
                && self.mark.is_none_or(|m| m.is_finite() && m > 0.)
                && !self.legs.is_empty()
                && self.legs.len() <= 2
                && self.legs.windows(2).all(|v| v[0].leg < v[1].leg)
                && self.legs.iter().all(|p| p.leg < 2
                    && p.units.is_finite()
                    && p.units != 0.
                    && p.parts
                        .iter()
                        .all(|(_, q)| q.is_finite() && q.signum() == p.units.signum())),
            "待结算资金费记录与账户不符"
        );
        Ok(())
    }
    fn request(&self) -> Request {
        Request {
            at: self.at,
            previous: self.credited.map(|c| c.reference),
            account_legs: if self.binding.is_some() {
                self.legs.len() as u8
            } else {
                0
            },
            need_mark: self.binding.is_none() && self.mark.is_none(),
            expected: self.expected,
        }
    }
}

#[derive(Clone)]
enum Change {
    Hold(Box<Snapshot>),
    Clear(i64),
    Post(i64, Value),
}

#[derive(Default)]
pub(in crate::trading) struct Journal {
    feed: Option<Feed>,
    pending: BTreeMap<i64, Snapshot>,
    last: i64,
    deferred: Vec<Update>,
    // Ledger commits use a shared reference. The single owner appends
    // synchronously and acknowledges writes only after the SQL commit.
    changes: Mutex<Vec<Change>>,
}

impl Journal {
    pub async fn load(db: &SqlitePool) -> Result<Self> {
        // Additive, so previous versions can still open old journals.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS funding_events(
            cutoff INTEGER PRIMARY KEY, snapshot TEXT NOT NULL, posting TEXT
        )",
        )
        .execute(db)
        .await?;
        sqlx::raw_sql("CREATE INDEX IF NOT EXISTS funding_open ON funding_events(cutoff) WHERE posting IS NULL;
            CREATE INDEX IF NOT EXISTS funding_applied ON funding_events(json_extract(posting,'$.applied') DESC,cutoff DESC) WHERE posting IS NOT NULL;")
            .execute(db).await?;
        let last: i64 = sqlx::query_scalar("SELECT coalesce(max(cutoff),0) FROM funding_events")
            .fetch_one(db)
            .await?;
        let pending: Vec<(i64, Json<Snapshot>)> = sqlx::query_as(
            "SELECT cutoff,snapshot FROM funding_events WHERE posting IS NULL ORDER BY cutoff",
        )
        .fetch_all(db)
        .await?;
        let mut journal = Self {
            last,
            ..Self::default()
        };
        for (at, Json(s)) in pending {
            ensure!(at == s.at, "待结算资金费记录时点不符");
            journal.pending.insert(at, s);
        }
        Ok(journal)
    }
    pub fn connect(&mut self, key: &Identity, feed: Feed) -> Result<()> {
        ensure!(
            key.exchange == feed.instrument.exchange
                && key.symbol == feed.instrument.symbol
                && feed.binding.is_some() == (key.environment == "recorded"),
            "资金费市场与执行账户不符"
        );
        for (&at, snapshot) in &self.pending {
            snapshot.check(key, at)?;
            ensure!(
                snapshot.instrument == feed.instrument && snapshot.binding == feed.binding,
                "资金费市场合约规格不一致"
            );
            feed.request(snapshot.request());
        }
        self.feed = Some(feed);
        Ok(())
    }
    fn change(&mut self, c: Change) {
        self.changes
            .get_mut()
            .expect("single ledger writer")
            .push(c);
    }
    fn capture(&mut self, at: i64, mark: Option<f64>, legs: Vec<Exposure>) {
        if at <= self.last || !boundary(at) {
            return;
        }
        let Some(feed) = &self.feed else { return };
        // A flat cutoff must also be sealed. A later fill can complete
        // before a delayed market close reaches the strategy clock.
        self.last = at;
        if legs.is_empty() {
            return;
        }
        let s = Snapshot {
            at,
            instrument: feed.instrument.clone(),
            binding: feed.binding.clone(),
            credited: None,
            mark: mark.filter(|v| v.is_finite() && *v > 0.),
            legs,
            waiting: None,
            expected: false,
        };
        feed.request(s.request());
        self.change(Change::Hold(Box::new(s.clone())));
        self.pending.insert(at, s);
    }
    pub fn capture_account(&mut self, account: &Account, unit: f64, bar: Bar) {
        if self.feed.is_none() || !boundary(bar.ts) || bar.funding_bps.is_some() {
            return;
        }
        let legs = Side::BOTH
            .into_iter()
            .filter_map(|side| {
                let leg = &account.legs[side.index()];
                let p = leg.position.as_ref()?;
                Some(Exposure {
                    leg: side.index(),
                    position: p.funding_key(),
                    units: side.sign() * p.lots as f64 * unit,
                    parts: leg
                        .parts
                        .iter()
                        .map(|v| (v.id, side.sign() * v.position.lots as f64 * unit))
                        .collect(),
                })
            })
            .collect();
        self.capture(bar.ts, bar.mark, legs);
    }
    pub fn capture_layered(&mut self, portfolio: &Portfolio, bar: Bar) {
        if self.feed.is_none() || !boundary(bar.ts) {
            return;
        }
        self.capture(bar.ts, bar.mark, Self::basket_positions(portfolio, None));
    }
    fn basket_positions(
        portfolio: &Portfolio,
        adjustment: Option<(usize, i64, f64)>,
    ) -> Vec<Exposure> {
        portfolio
            .legs()
            .enumerate()
            .filter_map(|(leg, f)| {
                let active = f.active.as_ref()?;
                let units = if let Some((i, lots, unit)) = adjustment
                    && leg == i
                {
                    lots as f64 * unit
                } else {
                    f.balance.qty()
                };
                (units != 0.).then_some(Exposure {
                    leg,
                    position: active.reference.entry.id,
                    units,
                    parts: vec![],
                })
            })
            .collect()
    }
    /// A real order can span a cutoff while its entire fill report reaches
    /// the strategy before the candle. The real broker completes one order
    /// at a time. Freeze both legs before applying the post-cutoff portion.
    pub fn before_report(
        &mut self,
        portfolio: &Portfolio,
        lot: f64,
        fills: &[crate::trading::ExternalFill],
    ) {
        if self.feed.is_none() || fills.is_empty() {
            return;
        }
        let at = (portfolio.primary.last_close.div_euclid(3600) + 1) * 3600;
        if self.last >= at || !fills.iter().any(|v| v.receipt.at > at) {
            return;
        }
        let id = fills[0].receipt.order_id;
        let Some((leg, ticket)) = portfolio
            .pending()
            .into_iter()
            .find(|(_, p)| p.order.id == id)
        else {
            return;
        };
        // exchange_report already validated every id, quantity and total.
        let filled: i64 = fills
            .iter()
            .filter(|v| v.receipt.at <= at)
            .map(|v| v.receipt.lots)
            .sum();
        let sign = ticket.order.side.sign() as i64
            * if ticket.order.action.increase() {
                1
            } else {
                -1
            };
        let lots = portfolio.leg(leg).balance.lots + sign * filled;
        self.capture(
            at,
            None,
            Self::basket_positions(portfolio, Some((leg, lots, lot))),
        );
    }

    /// Apply only reports already observable at this decision. Matching by
    /// cutoff (not arrival order) makes retries and reverse arrivals safe.
    fn drain(
        &mut self,
        through: i64,
        mut apply: impl FnMut(Option<&Exposure>, f64, f64, i64) -> Result<()>,
        rounded: bool,
    ) -> Result<()> {
        if let Some(feed) = &mut self.feed {
            while let Some(u) = feed.next() {
                self.deferred.push(u);
            }
        }
        if self.deferred.is_empty() {
            return Ok(());
        }
        for update in std::mem::take(&mut self.deferred) {
            let at = update.at;
            if update.seen > through {
                self.deferred.push(update);
                continue;
            }
            let Some(mut s) = self.pending.remove(&at) else {
                continue;
            };
            match update.outcome {
                Outcome::Pending(reason) => {
                    s.expected |= matches!(
                        reason,
                        Waiting::Publication
                            | Waiting::Mark
                            | Waiting::Statement
                            | Waiting::Conflict
                    );
                    s.waiting = Some(reason);
                }
                Outcome::NotDue if !s.expected => {
                    self.change(Change::Clear(at));
                    continue;
                }
                Outcome::Paid(cash)
                    if s.binding.is_some()
                        && cash.valid(at, update.seen)
                        && (s.legs.len() == 1 || cash.proof == Proof::AccountBook)
                        && s.credited.is_none_or(|v| {
                            cash.rows > v.rows
                                || (cash.reference == v.reference
                                    && cash.amount == v.amount
                                    && cash.posted_ms == v.posted_ms
                                    && cash.rows == v.rows)
                        }) =>
                {
                    let leg = (s.legs.len() == 1).then(|| &s.legs[0]);
                    let delta = cash.amount - s.credited.map_or(0., |prev| prev.amount);
                    if delta != 0. {
                        apply(leg, leg.map_or(0., |l| delta / l.units), delta, through)?;
                    }
                    if cash.complete(s.request(), update.seen) {
                        self.change(Change::Post(at,json!({"source":cash.proof,"posted":cash.posted_ms/1000,
                            "amount":cash.amount,"rows":cash.rows,"seen":update.seen,"applied":through,
                            "reference":hex::encode(cash.reference),"shared":leg.is_none()})));
                        continue;
                    }
                    s.credited = Some(cash);
                    s.expected = true;
                    s.waiting = Some(Waiting::Statement);
                }
                Outcome::Published(rate) | Outcome::Streamed(rate)
                    if s.binding.is_none()
                        && rate.valid(&s.instrument.exchange, at, update.seen)
                        && s.mark.or(rate.mark).is_some() =>
                {
                    let mark = s.mark.or(rate.mark).unwrap();
                    let delta = mark * rate.value;
                    let mut amounts = Vec::new();
                    for leg in &s.legs {
                        let amount = leg.units * delta;
                        let amount = if rounded { money(amount) } else { amount };
                        ensure!(amount.is_finite(), "资金费金额越界");
                        apply(Some(leg), delta, amount, through)?;
                        amounts.push(amount);
                    }
                    let total = amounts.iter().sum::<f64>();
                    let source = if matches!(update.outcome, Outcome::Streamed(_)) {
                        "rate_push"
                    } else {
                        "rate_history"
                    };
                    self.change(Change::Post(at,json!({"source":source,"rate":rate.value,"posted":rate.posted,
                        "seen":update.seen,"applied":through,"mark":mark,"amount":total,"legs":amounts})));
                    continue;
                }
                _ => {
                    // An inconsistent reply cannot clear an existing liability.
                    s.waiting = Some(Waiting::History);
                    if let Some(feed) = &self.feed {
                        feed.request(s.request());
                    }
                }
            }
            self.change(Change::Hold(Box::new(s.clone())));
            self.pending.insert(at, s);
        }
        Ok(())
    }

    pub fn account(&mut self, account: &mut Account, unit: f64, through: i64) -> Result<()> {
        self.drain(
            through,
            |leg, delta, amount, _| {
                account.cash = money(account.cash - amount);
                account.stats.funding = money(account.stats.funding + amount);
                ensure!(
                    account.cash.is_finite() && account.stats.funding.is_finite(),
                    "资金费入账金额越界"
                );
                let Some(leg) = leg else { return Ok(()) };
                let current = &mut account.legs[leg.leg];
                if let Some(p) = &mut current.position
                    && p.funding_key() == leg.position
                {
                    p.funding = money(p.funding + amount);
                    if let Some(protection) = &mut p.protection {
                        protection.funding_per_unit += amount / (p.lots as f64 * unit);
                    }
                    for part in &mut current.parts {
                        if let Some((_, qty)) = leg.parts.iter().find(|(id, _)| *id == part.id) {
                            part.position.funding += qty * delta;
                        }
                    }
                }
                Ok(())
            },
            true,
        )
    }

    pub fn layered(
        &mut self,
        portfolio: &mut Portfolio,
        d: Option<&Decisions<'_>>,
        through: i64,
    ) -> Result<()> {
        self.drain(
            through,
            |leg, _, amount, visible| {
                if let Some(leg) = leg {
                    portfolio.credit_funding(d, leg.leg, leg.position, amount, visible)
                } else {
                    portfolio.shared_funding(amount)
                }
            },
            false,
        )
    }

    pub fn dirty(&self) -> bool {
        !self
            .changes
            .lock()
            .expect("single ledger writer")
            .is_empty()
    }

    pub async fn write(&self, tx: &mut SqliteConnection) -> Result<usize> {
        let changes = self.changes.lock().expect("single ledger writer").clone();
        for c in &changes {
            let result=match c{
                Change::Hold(s)=>sqlx::query("INSERT INTO funding_events(cutoff,snapshot) VALUES(?,?)
                  ON CONFLICT(cutoff) DO UPDATE SET snapshot=excluded.snapshot WHERE posting IS NULL")
                    .bind(s.at).bind(Json(s)).execute(&mut *tx).await?,
                Change::Clear(t)=>sqlx::query("DELETE FROM funding_events WHERE cutoff=? AND posting IS NULL")
                    .bind(t).execute(&mut *tx).await?,
                Change::Post(t,row)=>sqlx::query("UPDATE funding_events SET posting=? WHERE cutoff=? AND posting IS NULL")
                    .bind(Json(row)).bind(t).execute(&mut *tx).await?,
            };
            ensure!(result.rows_affected() == 1, "资金费流水与账户快照冲突");
        }
        Ok(changes.len())
    }
    pub fn committed(&self, n: usize) {
        if n > 0 {
            self.changes
                .lock()
                .expect("single ledger writer")
                .drain(..n);
        }
    }
}

pub(super) async fn status(conn: &mut SqliteConnection) -> Result<Value> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='funding_events')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !present {
        return Ok(Value::Null);
    }
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM funding_events WHERE posting IS NULL")
            .fetch_one(&mut *conn)
            .await?;
    let oldest: Option<Json<Snapshot>> = sqlx::query_scalar(
        "SELECT snapshot FROM funding_events WHERE posting IS NULL ORDER BY cutoff LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let first = oldest.map(|Json(s)| {
        json!({"at":s.at,"waiting":s.waiting,
        "delayed":chrono::Utc::now().timestamp().saturating_sub(s.at)>=300})
    });
    Ok(json!({"pending":pending,"oldest":first}))
}

pub(super) async fn summary(conn: &mut SqliteConnection) -> Result<Value> {
    let mut data = status(conn).await?;
    if data.is_null() {
        return Ok(data);
    }
    let latest:Option<(i64,Json<Value>)>=sqlx::query_as("SELECT cutoff,posting FROM funding_events WHERE posting IS NOT NULL ORDER BY json_extract(posting,'$.applied') DESC, cutoff DESC LIMIT 1")
        .fetch_optional(&mut *conn).await?;
    let last = latest.map(|(at, Json(mut row))| {
        if let Some(map) = row.as_object_mut() {
            map.remove("reference");
        }
        row["at"] = json!(at);
        row
    });
    data["last"] = json!(last);
    if data["pending"].as_u64().unwrap_or_default() > 0 {
        let partial:Option<(i64,Json<Cash>)>=sqlx::query_as("SELECT cutoff,json_extract(snapshot,'$.credited') FROM funding_events
            WHERE posting IS NULL AND json_type(snapshot,'$.credited')='object' ORDER BY cutoff DESC LIMIT 1")
             .fetch_optional(&mut *conn).await?;
        if let Some((at, Json(c))) = partial {
            data["partial"] = json!({"at":at,"source":c.proof,"rows":c.rows,"amount":c.amount});
        }
    }
    Ok(data)
}

mod recovery;

#[cfg(test)]
mod tests;
