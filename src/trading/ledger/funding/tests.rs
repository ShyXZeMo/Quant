use super::*;
use crate::{
    domain::Instrument,
    engine::Position,
    market::funding::{Rate, Worker},
};
fn key(exchange: &str) -> Identity {
    Identity {
        symbol: "ETH_USDT".into(),
        account: "demo".into(),
        workspace: "test".into(),
        environment: "paper".into(),
        exchange: exchange.into(),
    }
}
fn channel(venue: &str) -> (Feed, Worker) {
    Feed::channel(&Instrument {
        exchange: venue.into(),
        symbol: "ETH_USDT".into(),
        tick_size: 0.01,
        lot_size: 1.,
        contract_size: 0.1,
    })
}
fn held(lots: i64, id: u64) -> Option<Position> {
    Some(Position {
        opened_at: 1234,
        opening_order: Some(id),
        lots,
        avg: 100.,
        ..Default::default()
    })
}
fn publish(worker: &Worker, at: i64, seen: i64, rate: f64) {
    worker
        .updates
        .send(Update {
            at,
            seen,
            outcome: Outcome::Published(Rate {
                posted: at,
                value: rate,
                mark: None,
            }),
        })
        .unwrap();
}
fn capture(j: &mut Journal, a: &Account, ts: i64) {
    j.capture_account(
        a,
        0.1,
        Bar {
            ts,
            mark: Some(100.),
            ..Default::default()
        },
    )
}

#[test]
fn account_venue_sign_qty_identity_visibility_and_exactly_once() -> Result<()> {
    for venue in ["gate", "binance", "okx", "bitget"] {
        let mut j = Journal::default();
        let (feed, mut worker) = channel(venue);
        let mut a = Account::new(1000.);
        assert!(j.connect(&key("wrong"), channel(venue).0).is_err());
        j.connect(&key(venue), feed)?;
        capture(&mut j, &a, 3600);
        assert!(worker.requests.try_recv().is_err());
        a.legs[0].position = held(3, 1);
        a.legs[1].position = held(1, 2);
        for t in [7190, 7200, 7200, 7210] {
            capture(&mut j, &a, t);
        }
        assert_eq!(worker.requests.try_recv()?.at, 7200);
        assert!(worker.requests.try_recv().is_err());
        // The old long has grown. A different short was opened during
        // the very same second. Neither can alter quantity at settlement.
        a.legs[0].position.as_mut().unwrap().lots = 10;
        a.legs[1].position = held(11, 3);
        for _ in 0..2 {
            publish(&worker, 7200, 7350, 0.01);
        }
        j.account(&mut a, 0.1, 7349)?;
        assert_eq!(a.cash, 1000.);
        j.account(&mut a, 0.1, 7350)?;
        assert_eq!((a.cash, a.stats.funding), (999.8, 0.2));
        assert_eq!(a.legs[0].position.as_ref().unwrap().funding, 0.3);
        assert_eq!(a.legs[1].position.as_ref().unwrap().funding, 0.);
        assert!(j.pending.is_empty());
        publish(&worker, 7200, 7360, 0.01);
        j.account(&mut a, 0.1, 7360)?;
        assert_eq!(a.cash, 999.8);
    }
    Ok(())
}

#[test]
fn reverse_arrivals_after_exit_and_late_mark_never_use_current_prices() -> Result<()> {
    let mut j = Journal::default();
    let (feed, mut worker) = channel("gate");
    j.connect(&key("gate"), feed)?;
    let mut a = Account::new(1000.);
    a.legs[0].position = held(2, 1);
    j.capture_account(
        &a,
        0.1,
        Bar {
            ts: 3600,
            close: 999.,
            ..Default::default()
        },
    );
    assert!(worker.requests.try_recv()?.need_mark);
    a.legs[0].position = held(4, 2);
    capture(&mut j, &a, 7200);
    a.legs[0].position = None;
    publish(&worker, 7200, 7500, -0.02);
    j.account(&mut a, 0.1, 7500)?;
    assert_eq!(a.cash, 1000.8);
    // No matching mark => still outstanding, conservative on invalid marks.
    publish(&worker, 3600, 7501, 0.01);
    j.account(&mut a, 0.1, 7501)?;
    assert_eq!(a.cash, 1000.8);
    assert_eq!(j.pending.len(), 1);
    worker
        .updates
        .send(Update {
            at: 3600,
            seen: 7560,
            outcome: Outcome::Published(Rate {
                posted: 3601,
                value: 0.01,
                mark: Some(200.),
            }),
        })
        .unwrap();
    j.account(&mut a, 0.1, 7560)?;
    assert_eq!((a.cash, a.stats.funding), (1000.4, -0.4));
    assert_eq!(a.stats.fills, 0);
    Ok(())
}

#[tokio::test]
async fn pending_and_postings_survive_reopen_and_atomic_rollback() -> Result<()> {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    let mut j = Journal::load(&pool).await?;
    let (feed, worker) = channel("gate");
    j.connect(&key("gate"), feed)?;
    let mut a = Account::new(1000.);
    a.legs[1].position = held(4, 2);
    capture(&mut j, &a, 7200);
    worker
        .updates
        .send(Update {
            at: 7200,
            seen: 7215,
            outcome: Outcome::Pending(Waiting::Publication),
        })
        .unwrap();
    j.account(&mut a, 0.1, 7215)?;
    let mut tx = pool.begin().await?;
    let n = j.write(&mut tx).await?;
    let view = summary(&mut tx).await?;
    assert_eq!(view["pending"], 1);
    assert_eq!(view["oldest"]["waiting"], "publication");
    tx.commit().await?;
    j.committed(n);
    drop(j);
    let mut restored = Journal::load(&pool).await?;
    let (f, mut w) = channel("gate");
    restored.connect(&key("gate"), f)?;
    let req = w.requests.try_recv()?;
    assert_eq!((req.at, req.expected), (7200, true));
    w.updates
        .send(Update {
            at: 7200,
            seen: 7230,
            outcome: Outcome::NotDue,
        })
        .unwrap();
    restored.account(&mut a, 0.1, 7230)?;
    assert_eq!(restored.pending.len(), 1);
    publish(&w, 7200, 7280, 0.01);
    restored.account(&mut a, 0.1, 7300)?;
    assert_eq!(a.cash, 1000.4);
    let mut tx = pool.begin().await?;
    restored.write(&mut tx).await?;
    assert_eq!(summary(&mut tx).await?["pending"], 0);
    tx.rollback().await?;
    assert_eq!(Journal::load(&pool).await?.pending.len(), 1);
    let mut tx = pool.begin().await?;
    let n = restored.write(&mut tx).await?;
    let last = summary(&mut tx).await?["last"].clone();
    assert_eq!(last["applied"], 7300);
    assert_eq!(last["at"], 7200);
    assert_eq!(last["amount"], -0.4);
    tx.commit().await?;
    restored.committed(n);
    let mut verified = Journal::load(&pool).await?;
    let (feed, mut w) = channel("gate");
    verified.connect(&key("gate"), feed)?;
    capture(&mut verified, &a, 7200);
    assert!(w.requests.try_recv().is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM funding_events WHERE posting IS NOT NULL"
        )
        .fetch_one(&pool)
        .await?,
        1
    );
    Ok(())
}

fn bound(feed: &mut Feed) -> Identity {
    feed.binding = Some(Binding {
        account: "fixture".into(),
        revision: 1,
        environment: "live".into(),
        verified: "private".into(),
    });
    Identity {
        environment: "recorded".into(),
        ..key("gate")
    }
}

fn paid(worker: &Worker, seen: i64, amount: f64, rows: u32, proof: Proof) {
    worker
        .updates
        .send(Update {
            at: 3600,
            seen,
            outcome: Outcome::Paid(Cash {
                amount,
                rows,
                proof,
                posted_ms: 3600100,
                full_hour: false,
                reference: [rows as u8; 32],
            }),
        })
        .unwrap();
}

#[test]
fn confirmed_payment_ignores_public_price_and_duplicate_receipts() -> Result<()> {
    let (mut feed, mut worker) = channel("gate");
    let mut j = Journal::default();
    let identity = bound(&mut feed);
    assert!(j.connect(&identity, channel("gate").0).is_err());
    j.connect(&identity, feed)?;
    let mut a = Account::new(1000.);
    a.legs[0].position = held(3, 1);
    j.capture_account(
        &a,
        0.1,
        Bar {
            ts: 3600,
            ..Default::default()
        },
    );
    assert_eq!(
        worker.requests.try_recv()?,
        Request {
            at: 3600,
            account_legs: 1,
            previous: None,
            expected: false,
            need_mark: false
        }
    );
    publish(&worker, 3600, 3601, 0.5);
    j.account(&mut a, 0.1, 3601)?;
    assert_eq!(a.cash, 1000.);
    assert_eq!(worker.requests.try_recv()?.account_legs, 1);
    paid(&worker, 3603, -0.00112233, 1, Proof::AccountPush);
    paid(&worker, 3604, -0.00112233, 1, Proof::AccountBook);
    j.account(&mut a, 0.1, 3602)?;
    assert_eq!(a.cash, 1000.);
    j.account(&mut a, 0.1, 3604)?;
    assert_eq!(a.cash, 1000.00112233);
    assert_eq!(a.stats.funding, -0.00112233);
    assert_eq!(a.legs[0].position.as_ref().unwrap().funding, -0.00112233);
    assert!(j.pending.is_empty());
    Ok(())
}

#[tokio::test]
async fn partial_dual_payment_survives_restart_and_never_invents_leg_costs() -> Result<()> {
    let db = SqlitePool::connect("sqlite::memory:").await?;
    let mut j = Journal::load(&db).await?;
    let (mut feed, mut worker) = channel("gate");
    let identity = bound(&mut feed);
    j.connect(&identity, feed)?;
    let mut a = Account::new(1000.);
    a.legs[0].position = held(3, 1);
    a.legs[1].position = held(1, 2);
    capture(&mut j, &a, 3600);
    assert_eq!(worker.requests.try_recv()?.account_legs, 2);
    paid(&worker, 3601, 0.35, 1, Proof::AccountPush);
    j.account(&mut a, 0.1, 3601)?;
    assert_eq!(a.cash, 1000.);
    assert_eq!(worker.requests.try_recv()?.account_legs, 2);
    paid(&worker, 3602, 0.35, 1, Proof::AccountBook);
    paid(&worker, 3604, 0.35, 1, Proof::AccountBook);
    j.account(&mut a, 0.1, 3604)?;
    assert_eq!((a.cash, a.stats.funding), (999.65, 0.35));
    let mut tx = db.begin().await?;
    j.write(&mut tx).await?;
    let info = summary(&mut tx).await?;
    assert_eq!(info["partial"]["amount"], 0.35);
    assert_eq!(info["pending"], 1);
    assert!(!info.to_string().contains("private"));
    tx.commit().await?;
    let mut j = Journal::load(&db).await?;
    let (mut other, _) = channel("gate");
    bound(&mut other);
    other.binding.as_mut().unwrap().revision = 2;
    assert!(j.connect(&identity, other).is_err());
    let (mut feed, mut worker) = channel("gate");
    bound(&mut feed);
    j.connect(&identity, feed)?;
    assert!(worker.requests.try_recv()?.expected);
    paid(&worker, 3606, 0.35, 1, Proof::AccountBook);
    paid(&worker, 3607, 0.11, 2, Proof::AccountBook);
    paid(&worker, 3608, 0.11, 2, Proof::AccountBook);
    j.account(&mut a, 0.1, 3610)?;
    assert_eq!((a.cash, a.stats.funding), (999.89, 0.11));
    assert!(
        a.legs
            .iter()
            .all(|leg| leg.position.as_ref().unwrap().funding == 0.)
    );
    let mut tx = db.begin().await?;
    j.write(&mut tx).await?;
    let info = summary(&mut tx).await?;
    assert_eq!(info["pending"], 0);
    assert_eq!(info["last"]["amount"], 0.11);
    assert_eq!(info["last"]["shared"], true);
    assert!(info["last"].get("rate").is_none());
    assert!(info["last"].get("reference").is_none());
    tx.commit().await?;
    Ok(())
}

#[test]
fn single_net_dual_statement_must_cover_the_complete_hour_before_closing() -> Result<()> {
    let (mut feed, worker) = channel("gate");
    let mut journal = Journal::default();
    let key = bound(&mut feed);
    journal.connect(&key, feed)?;
    let mut a = Account::new(1000.);
    a.legs[0].position = held(5, 1);
    a.legs[1].position = held(2, 2);
    capture(&mut journal, &a, 3600);
    for (seen, full_hour) in [(3601, false), (7200, false), (7202, true)] {
        worker.updates.send(Update {
            at: 3600,
            seen,
            outcome: Outcome::Paid(Cash {
                amount: -0.18,
                posted_ms: 3600620,
                rows: 1,
                proof: Proof::AccountBook,
                full_hour,
                reference: [42; 32],
            }),
        })?;
        journal.account(&mut a, 0.1, seen)?;
        assert_eq!(journal.pending.is_empty(), full_hour);
        assert_eq!((a.cash, a.stats.funding), (1000.18, -0.18));
    }
    Ok(())
}
