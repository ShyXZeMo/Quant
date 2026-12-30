use super::*;
use crate::market::funding::Rate;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
pub(super) fn inst(venue: &str) -> Instrument {
    Instrument {
        exchange: venue.into(),
        symbol: "ETH_USDT".into(),
        contract_size: 1.,
        tick_size: 0.01,
        lot_size: 0.001,
    }
}
fn request(at: i64) -> Request {
    Request {
        account_legs: 0,
        previous: None,
        at,
        need_mark: false,
        expected: false,
    }
}
#[tokio::test]
async fn pending_does_not_block_other_hours_and_missing_turns_into_real_zero() {
    let (mut feed, worker) = Feed::channel(&inst("gate"));
    let visits = Arc::new(AtomicUsize::new(0));
    let seen = visits.clone();
    let task = tokio::spawn(serve(worker, move |q| {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        async move {
            if q.at == 7200 {
                return Outcome::NotDue;
            }
            if n == 0 {
                return Outcome::Pending(Waiting::Publication);
            }
            assert!(q.expected);
            Outcome::Published(Rate {
                posted: q.at,
                value: 0.,
                mark: None,
            })
        }
    }));
    feed.request(request(3600));
    feed.request(request(7200));
    let changes = timeout(Duration::from_secs(5), async {
        let mut results = vec![];
        while results.len() < 3 {
            if let Some(u) = feed.next() {
                results.push((u.at, u.outcome));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        results
    })
    .await
    .unwrap();
    assert_eq!(
        changes,
        [
            (3600, Outcome::Pending(Waiting::Publication)),
            (7200, Outcome::NotDue),
            (
                3600,
                Outcome::Published(Rate {
                    posted: 3600,
                    value: 0.,
                    mark: None
                })
            )
        ]
    );
    assert_eq!(visits.load(Ordering::SeqCst), 3);
    drop(feed);
    timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry_delay(100), Duration::from_secs(300));
}
#[tokio::test]
async fn stalled_funding_reader_is_cancelled_without_waiting_for_network() {
    let (mut feed, worker) = Feed::channel(&inst("gate"));
    let (started, mut check) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(serve(worker, move |_| {
        let tx = started.clone();
        async move {
            tx.send(()).await.unwrap();
            std::future::pending::<Outcome>().await
        }
    }));
    feed.request(request(3600));
    check.recv().await.unwrap();
    for _ in 0..1000 {
        assert!(feed.next().is_none());
    }
    drop(feed);
    timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
#[ignore = "unsigned funding history for four markets; no accounts"]
async fn public_published_funding_is_exchange_specific() {
    let at = (Utc::now().timestamp() - 900) / 28800 * 28800;
    let mut failed = vec![];
    for v in ["gate", "okx", "binance", "bitget"] {
        let contract = inst(v);
        let fetched = provider::lookup(&contract, request(at)).await;
        match fetched {
            Ok(Outcome::Published(rate)) if rate.valid(v, at, Utc::now().timestamp()) => {
                let actual = resolve(
                    &contract,
                    Request {
                        need_mark: true,
                        ..request(at)
                    },
                )
                .await;
                let reference = provider::recent(&contract, at - 3600, at)
                    .await
                    .unwrap_or_default();
                if !matches!(actual,Outcome::Published(r) if r.mark.is_some() && r.value==rate.value)
                    || reference.get(&at) != Some(&rate.value)
                {
                    eprintln!("{v}: mark or warm-up mismatch {actual:?}");
                    failed.push(v);
                } else {
                    eprintln!("{v}: ETH_USDT published cutoff, mark and warm-up {at} verified");
                }
                let after = at + 3600;
                if after + 900 < Utc::now().timestamp() {
                    match provider::lookup(&contract, request(after)).await {
                        Ok(Outcome::NotDue | Outcome::Published(_)) => {
                            eprintln!("{v}: adjacent calendar verified")
                        }
                        other => {
                            eprintln!("{v}: adjacent hour {other:?}");
                            failed.push(v);
                        }
                    }
                }
            }
            other => {
                eprintln!("{v}: {other:?}");
                failed.push(v);
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

fn credit(at: i64) -> crate::market::funding::Cash {
    use crate::market::funding::{Cash, Proof};
    Cash {
        amount: -0.303,
        posted_ms: at * 1000,
        proof: Proof::AccountPush,
        rows: 1,
        full_hour: false,
        reference: [1; 32],
    }
}
async fn receive(feed: &mut Feed) -> Update {
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(u) = feed.next() {
                return u;
            }
            tokio::time::sleep(Duration::from_millis(5)).await
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn pushes_beat_stalled_reads_arrive_before_capture_and_do_not_cross_domains() {
    let at = Utc::now().timestamp() / 3600 * 3600;
    let q = Request {
        account_legs: 1,
        ..request(at)
    };
    let cash = credit(at);
    let notice = Notice::Credit(cash);
    let rate = Notice::Settled(Rate {
        posted: at,
        value: 0.5,
        mark: None,
    });
    assert!(pushed("gate", request(at), notice, at).is_none());
    assert!(
        pushed(
            "gate",
            Request {
                account_legs: 2,
                ..q
            },
            notice,
            at
        )
        .is_none()
    );
    assert!(pushed("gate", q, rate, at).is_none());
    assert!(
        pushed(
            "gate",
            Request {
                need_mark: true,
                ..request(at)
            },
            rate,
            at
        )
        .is_none()
    );
    assert!(matches!(
        pushed("gate", request(at), rate, at),
        Some(Outcome::Streamed(_))
    ));
    assert_eq!(
        resolve(&inst("gate"), q).await,
        Outcome::Pending(Waiting::Identity)
    );
    for early in [true, false] {
        let (mut feed, worker) = Feed::channel(&inst("gate"));
        let (tx, rx) = mpsc::channel(2);
        let (sent, mut start) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve_pushed(worker, rx, "gate".into(), None, move |_| {
            let sent = sent.clone();
            async move {
                sent.send(()).unwrap();
                std::future::pending::<Outcome>().await
            }
        }));
        let event = Pulse { at, notice };
        if early {
            tx.send(event).await.unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        feed.request(q);
        if !early {
            timeout(Duration::from_secs(4), start.recv())
                .await
                .unwrap()
                .unwrap();
            tx.send(event).await.unwrap();
        }
        assert_eq!(receive(&mut feed).await.outcome, Outcome::Paid(cash));
        tx.send(event).await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(feed.next().is_none());
        assert!(start.try_recv().is_err());
        drop(feed);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(tx.is_closed());
    }
}

#[tokio::test]
async fn in_flight_empty_result_cannot_cancel_new_dual_funding_receipt() {
    use crate::market::funding::Proof;
    let at = Utc::now().timestamp() / 3600 * 3600;
    let q = Request {
        account_legs: 2,
        ..request(at)
    };
    let (mut feed, worker) = Feed::channel(&inst("gate"));
    let (tx, rx) = mpsc::channel(4);
    let (called, mut reads) = mpsc::unbounded_channel();
    let task = tokio::spawn(serve_pushed(
        worker,
        rx,
        "gate".into(),
        None,
        move |request| {
            let (tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
            called.send((request, tx)).unwrap();
            async move { rx.await.unwrap() }
        },
    ));
    feed.request(q);
    let (_, done) = timeout(Duration::from_secs(4), reads.recv())
        .await
        .unwrap()
        .unwrap();
    tx.send(Pulse {
        at,
        notice: Notice::Credit(credit(at)),
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(1), async {
        while tx.capacity() != tx.max_capacity() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    done.send(Outcome::NotDue).unwrap();
    let (again, done) = timeout(Duration::from_secs(2), reads.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(again.expected);
    assert!(feed.next().is_none());
    let c = crate::market::funding::Cash {
        proof: Proof::AccountBook,
        ..credit(at)
    };
    done.send(Outcome::Paid(c)).unwrap();
    assert_eq!(receive(&mut feed).await.outcome, Outcome::Paid(c));
    tx.send(Pulse {
        at,
        notice: Notice::Check,
    })
    .await
    .unwrap();
    let (third, done) = timeout(Duration::from_secs(2), reads.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(third.previous, Some(c.reference));
    let both = Outcome::Paid(crate::market::funding::Cash {
        amount: 0.6,
        rows: 2,
        ..c
    });
    done.send(both).unwrap();
    assert_eq!(receive(&mut feed).await.outcome, both);
    drop(feed);
    task.await.unwrap();
}

/// Optional live boundary check. Only an explicit, upcoming UTC cutoff and
/// an exchange symbol are accepted. Never loads an account or places orders.
#[tokio::test]
#[ignore = "requires a nearby funding UTC boundary and unsigned public data"]
async fn live_rollover_over_a_real_hour() -> anyhow::Result<()> {
    let at = std::env::var("QX_FUNDING_AT")?.parse::<i64>()?;
    let venue = std::env::var("QX_FUNDING_VENUE")?;
    let symbol = std::env::var("QX_FUNDING_SYMBOL")?;
    let mut instrument = inst(&venue);
    instrument.symbol = symbol;
    instrument.validate()?;
    let start = Utc::now().timestamp();
    ensure!(
        crate::market::funding::boundary(at) && (start + 5..=start + 3600).contains(&at),
        "请选择未来一小时内的整点"
    );
    let mut feed = super::start(&instrument);
    // An independent observer of the shared public stream confirms the
    // underlying WS event. Its receiver never enters an account worker.
    let (tx, mut pushes) = mpsc::channel(4);
    super::push::subscribe(&instrument, tx);
    let until = at * 1000 - Utc::now().timestamp_millis();
    eprintln!(
        "{venue} {} listening before boundary {at}",
        instrument.symbol
    );
    tokio::time::sleep(Duration::from_millis(until.max(0) as u64)).await;
    feed.request(Request {
        expected: true,
        need_mark: true,
        ..request(at)
    });
    let mut saw_push = false;
    let mut received = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut samples = 0;
    let deadline = Instant::now() + Duration::from_secs(240);
    while Instant::now() < deadline {
        tick.tick().await;
        samples += 1;
        while let Ok(push) = pushes.try_recv() {
            if push.at == at {
                eprintln!(
                    "{} ms public funding event {:?}",
                    Utc::now().timestamp_millis() - at * 1000,
                    push.notice
                );
                saw_push = true;
            }
        }
        while let Some(update) = feed.next() {
            ensure!(
                update.at == at && update.seen >= at,
                "unexpected fee cutoff"
            );
            let elapsed = Utc::now().timestamp_millis() - at * 1000;
            eprintln!(
                "{elapsed} ms after boundary, {samples} polls: {:?}",
                update.outcome
            );
            match update.outcome {
                Outcome::Published(r) | Outcome::Streamed(r) => {
                    ensure!(
                        received.is_none() && r.valid(&venue, at, update.seen) && r.mark.is_some(),
                        "invalid or duplicate rate"
                    );
                    received = Some(r);
                }
                Outcome::Pending(_) => {}
                _ => anyhow::bail!("lost a known settlement"),
            }
        }
        if saw_push && received.is_some() {
            break;
        }
    }
    let paid = received.context("no published funding during the observation period")?;
    ensure!(saw_push, "no public notification");
    let rows = provider::recent(&instrument, at - 3600, at).await?;
    ensure!(
        rows.get(&at) == Some(&paid.value),
        "history disagrees with the invoice"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    ensure!(feed.next().is_none(), "duplicate funding reply");
    Ok(())
}

#[test]
fn empty_account_during_public_outage_does_not_turn_every_hour_into_a_liability() {
    for reason in [Waiting::History, Waiting::Calendar, Waiting::Unavailable] {
        assert_eq!(
            empty_statement(Ok(Outcome::Pending(reason))),
            Outcome::Pending(reason)
        );
    }
    assert_eq!(
        empty_statement(Ok(Outcome::Pending(Waiting::Publication))),
        Outcome::Pending(Waiting::Statement)
    );
    assert_eq!(empty_statement(Ok(Outcome::NotDue)), Outcome::NotDue);
    assert_eq!(
        empty_statement(Ok(Outcome::Published(Rate {
            posted: 3600,
            value: 0.6,
            mark: Some(100.)
        }))),
        Outcome::Pending(Waiting::Statement)
    );
    let q = Request {
        account_legs: 2,
        ..request(3600)
    };
    let mut one = credit(3600);
    one.proof = crate::market::funding::Proof::AccountBook;
    assert!(!one.complete(q, 7200));
    one.full_hour = true;
    assert!(one.complete(q, 7201));
}
