//! One read-only funding worker per execution account or simulation clock.
//! A slow or disconnected venue cannot hold up a candle or a protective order.
mod ownership;
mod provider;
mod push;
pub(super) mod recovery;
use crate::{
    domain::Instrument,
    exchange::{private::Billing, public::Feed as MarketFeed},
    market::funding::{Binding, Feed, Notice, Outcome, Pulse, Request, Update, Waiting, Worker},
    workbench::quotes,
};
use anyhow::{Context, ensure};
use chrono::Utc;
pub(in crate::workbench) use provider::{rates, recent};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};

pub(super) fn start(inst: &Instrument) -> Feed {
    launch(inst, None)
}

pub(super) fn connected(
    inst: &Instrument,
    runner: &super::dispatch::Runner<'_>,
) -> anyhow::Result<Feed> {
    let account = &runner.account;
    ensure!(
        runner.task.account_id == account.id
            && account.exchange == inst.exchange
            && runner.task.symbol == inst.symbol
            && runner.task.remote
            && runner.task.workspace == runner.access.workspace,
        "资金流水与执行账户不符"
    );
    let binding = Binding {
        account: account.id.clone(),
        revision: account.revision,
        environment: account.environment.clone(),
        verified: account
            .verified_id
            .clone()
            .context("资金流水账户身份未核验")?,
    };
    let billing = Billing::new(
        runner.api.clone(),
        inst.exchange.parse()?,
        &inst.symbol,
        &account.environment,
    )?;
    let owner = ownership::Owner {
        db: runner.db.clone(),
        binding,
        key: crate::trading::Identity {
            workspace: runner.task.workspace.clone(),
            account: format!("desk-{}", runner.task.id),
            environment: "recorded".into(),
            exchange: inst.exchange.clone(),
            symbol: inst.symbol.clone(),
        },
    };
    Ok(launch(inst, Some((owner, billing))))
}

fn launch(inst: &Instrument, private: Option<(ownership::Owner, Billing)>) -> Feed {
    let (mut feed, worker) = Feed::channel(inst);
    let (tx, rx) = mpsc::channel(16);
    let (owner, billing) = if let Some((owner, api)) = private {
        feed.binding = Some(owner.binding.clone());
        api.subscribe(tx);
        (Some(owner), Some(api))
    } else {
        push::subscribe(inst, tx);
        (None, None)
    };
    let instrument = inst.clone();
    tokio::spawn(serve_pushed(
        worker,
        rx,
        inst.exchange.clone(),
        owner,
        move |request| {
            let instrument = instrument.clone();
            let billing = billing.clone();
            async move {
                match billing {
                    Some(api) => resolve_account(&instrument, &api, request).await,
                    None => resolve(&instrument, request).await,
                }
            }
        },
    ));
    feed
}

// Consult the account first, without requiring a published rate, calendar or
// mark. Public data may rule out a non-settlement hour, never value a payment.
async fn resolve_account(inst: &Instrument, api: &Billing, req: Request) -> Outcome {
    if !(1..=2).contains(&req.account_legs) {
        return Outcome::Pending(Waiting::Identity);
    }
    match api.statement(req.at, req.previous).await {
        Ok(Some(receipt)) => Outcome::Paid(receipt),
        Err(_) => Outcome::Pending(Waiting::Unavailable),
        Ok(None) if req.expected => Outcome::Pending(Waiting::Statement),
        Ok(None) => empty_statement(provider::lookup(inst, req).await),
    }
}

fn empty_statement(public: anyhow::Result<Outcome>) -> Outcome {
    match public {
        Ok(Outcome::NotDue) => Outcome::NotDue,
        Ok(
            Outcome::Published(_)
            | Outcome::Streamed(_)
            | Outcome::Pending(Waiting::Publication | Waiting::Mark),
        ) => Outcome::Pending(Waiting::Statement),
        // A public outage does not establish that the account owes a fee.
        // Keep checking the calendar after it recovers.
        Ok(Outcome::Pending(why)) => Outcome::Pending(why),
        _ => Outcome::Pending(Waiting::Unavailable),
    }
}

async fn cutoff_mark(inst: &Instrument, end: i64) -> anyhow::Result<f64> {
    let feed = MarketFeed::new(inst, 60)?;
    let raw = quotes::funding(feed.mark_url(end - 60, end), 1).await?;
    let rows = feed.decode_marks(&raw, end - 60, end)?;
    if let [bar] = rows.as_slice()
        && bar.ts == end
        && bar.close.is_finite()
        && bar.close > 0.
    {
        return Ok(bar.close);
    }
    anyhow::bail!("结算时点缺少标记价格")
}
async fn resolve(inst: &Instrument, req: Request) -> Outcome {
    if req.account_legs != 0 {
        return Outcome::Pending(Waiting::Identity);
    }
    let result = match provider::lookup(inst, req).await {
        Ok(outcome) => outcome,
        Err(_) => return Outcome::Pending(Waiting::Unavailable),
    };
    if req.need_mark
        && let Outcome::Published(mut rate) = result
        && rate.mark.is_none()
    {
        // Bar-based execution may not carry a mark. Use a reference that
        // actually closed at the cutoff, never the current last trade.
        if let Ok(mark) = cutoff_mark(inst, req.at).await {
            rate.mark = Some(mark);
            return Outcome::Published(rate);
        }
        return Outcome::Pending(Waiting::Mark);
    }
    result
}

// Engine timestamps are whole seconds. A response received partway through
// a second was not observable at the preceding second's opening instant.
fn observation(at: i64, outcome: Outcome) -> Update {
    let t = Utc::now();
    Update {
        at,
        seen: t.timestamp() + i64::from(t.timestamp_subsec_nanos() != 0),
        outcome,
    }
}
struct Attempt {
    request: Request,
    next: Instant,
    failures: u32,
    previous: Option<Outcome>,
    /// At least one notice arrived after this GET started.
    check_again: bool,
}

fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((1_u64 << failures.min(9)).min(300))
}

#[cfg(test)]
async fn serve<F: Future<Output = Outcome>>(worker: Worker, read: impl Fn(Request) -> F) {
    let (_tx, rx) = mpsc::channel(1);
    serve_pushed(worker, rx, "gate".into(), None, read).await
}

fn pushed(venue: &str, req: Request, notice: Notice, seen: i64) -> Option<Outcome> {
    match notice {
        Notice::Credit(c)
            if req.account_legs == 1
                && c.proof == crate::market::funding::Proof::AccountPush
                && c.rows == 1
                && c.valid(req.at, seen) =>
        {
            Some(Outcome::Paid(c))
        }
        Notice::Settled(r)
            if req.account_legs == 0 && !req.need_mark && r.valid(venue, req.at, seen) =>
        {
            Some(Outcome::Streamed(r))
        }
        _ => None,
    }
}

enum Incoming {
    Push(Notice),
    Read(Outcome),
}

impl Attempt {
    // A dual-side statement may have only one entry initially. Apply that
    // truth immediately and keep checking for a second entry or a net bill.
    fn retry(&mut self, update: Update) -> bool {
        match update.outcome {
            Outcome::Pending(reason) => {
                self.request.expected |= matches!(
                    reason,
                    Waiting::Publication | Waiting::Mark | Waiting::Statement | Waiting::Conflict
                );
            }
            Outcome::Paid(c) if !c.complete(self.request, update.seen) => {
                self.request.expected = true;
                self.request.previous = Some(c.reference);
            }
            _ => return false,
        }
        self.next = Instant::now() + retry_delay(self.failures);
        self.failures = self.failures.saturating_add(1);
        true
    }
}

// One bounded HTTP operation per worker. A matching push wins even while a
// network read is stalled. Keep the current hour when a push beats the clock.
async fn serve_pushed<F: Future<Output = Outcome>>(
    mut worker: Worker,
    mut rx: mpsc::Receiver<Pulse>,
    venue: String,
    owner: Option<ownership::Owner>,
    read: impl Fn(Request) -> F,
) {
    let mut pending: BTreeMap<i64, Attempt> = BTreeMap::new();
    let mut cached = BTreeMap::<i64, Notice>::new();
    let mut flight: Option<(i64, std::pin::Pin<Box<tokio::time::Timeout<F>>>)> = None;
    let mut listening = true;
    loop {
        let next = pending
            .values()
            .min_by_key(|v| v.next)
            .map(|v| (v.request.at, v.next));
        let wake = next.map_or_else(Instant::now, |n| n.1);
        let (at, incoming) = tokio::select! {
            _=worker.updates.closed()=>break,
            req=worker.requests.recv()=>{
                let Some(request)=req else{break};
                let at=request.at;
                let grace=if request.account_legs>0 && listening && Utc::now().timestamp()-at<3{Duration::from_secs(2)}else{Duration::ZERO};
                pending.entry(at).or_insert(Attempt{request,next:Instant::now()+grace,failures:0,previous:None,check_again:false});
                let Some(notice)=cached.remove(&at) else {continue};
                (at,Incoming::Push(notice))
            }
            evt=rx.recv(),if listening=>{
                let Some(Pulse{at,notice})=evt else{listening=false;continue};
                if !pending.contains_key(&at){
                    let now=Utc::now().timestamp();
                    cached.retain(|&t,_| t>=now-7200);
                    if crate::market::funding::boundary(at) && (now-7200..=now+1).contains(&at)
                        && (notice!=Notice::Check || !cached.contains_key(&at)){
                        cached.insert(at,notice);
                    }
                    continue;
                }
                (at,Incoming::Push(notice))
            }
            _=sleep_until(wake),if next.is_some() && flight.is_none()=>{
                let at=next.expect("scheduled funding request").0;
                flight=Some((at,Box::pin(timeout(Duration::from_secs(15),read(pending[&at].request)))));
                continue;
            }
            result=async{flight.as_mut().expect("in-flight funding read").1.as_mut().await},if flight.is_some()=>{
                let at=flight.take().expect("in-flight funding read").0;
                let result=result.unwrap_or(Outcome::Pending(Waiting::Unavailable));
                (at,Incoming::Read(result))
            }
        };
        let Some(item) = pending.get_mut(&at) else {
            continue;
        };
        let result = match incoming {
            Incoming::Push(notice) => {
                let Some(result) = pushed(&venue, item.request, notice, Utc::now().timestamp())
                else {
                    // If a read started before the notice, its empty result
                    // cannot rule out the payment that just arrived.
                    if let Notice::Credit(c) = notice
                        && item.request.account_legs > 0
                        && c.valid(at, Utc::now().timestamp())
                    {
                        item.request.expected = true;
                    }
                    item.check_again = flight.as_ref().is_some_and(|f| f.0 == at);
                    item.next = Instant::now();
                    continue;
                };
                if flight.as_ref().is_some_and(|f| f.0 == at) {
                    flight = None;
                }
                result
            }
            Incoming::Read(result) => result,
        };
        let check_again = std::mem::take(&mut item.check_again);
        if check_again && result == Outcome::NotDue {
            item.next = Instant::now();
            continue;
        }
        if result.monetary() {
            item.request.expected = true
        }
        let result = ownership::verify(&owner, at, result).await;
        let update = observation(at, result);
        if item.retry(update) {
            if check_again {
                item.next = Instant::now();
            }
            if item.previous.replace(result) == Some(result) {
                continue;
            }
        } else {
            pending.remove(&at);
        }
        if worker.updates.send(update).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests;
