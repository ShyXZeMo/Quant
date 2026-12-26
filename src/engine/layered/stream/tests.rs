use super::*;
use crate::{
    engine::{Receipt, layered::Entry},
    strategy::layers::{Policy, Profile},
};
const T: i64 = 1704067200;
fn policy() -> Policy {
    let p: Profile =
        serde_json::from_str(include_str!("../../../../tests/fixtures/calibrated.json")).unwrap();
    let mut cfg = p.execution_modules;
    cfg.costs.simulation.latency_secs = 1;
    cfg
}
fn fresh(d: &Decisions) -> Flow {
    Flow::new(
        d,
        T,
        100.,
        [
            [(T - 120) as f64, 100.],
            [(T - 60) as f64, 100.],
            [T as f64, 100.],
        ]
        .into(),
    )
    .unwrap()
}
fn admit(side: i8, id: i64, at: i64) -> Edge {
    Edge::Admit(Reference {
        entry: Entry {
            id,
            at: at as f64,
            side,
            quote: 100.,
            mark: 100.,
            atr: 1.,
            features: [("edge".into(), 1.)].into(),
        },
        stop_at: at as f64,
        stop: 100. - 12. * f64::from(side),
        units: 10,
    })
}
fn release(t: i64, cumulative: i64) -> Edge {
    Edge::Release {
        id: 1,
        at: t as f64,
        cumulative,
    }
}
fn confirm(d: &Decisions, f: &mut Flow, p: &mut Paper, at: i64, price: f64) -> Step {
    p.print(d, f, at * 1_000_000, price, 30., false)
        .unwrap()
        .unwrap()
}
fn close(d: &Decisions, f: &mut Flow, price: f64, edges: Vec<Edge>) -> Vec<Step> {
    let at = f.last_close + 60;
    f.close(
        d,
        [at as f64, price, (at - 60) as f64, price],
        price,
        None,
        edges,
    )
    .unwrap()
}
fn copy(f: &Flow) -> Flow {
    serde_json::from_slice(&serde_json::to_vec(f).unwrap()).unwrap()
}

#[test]
fn same_plan_and_fills_for_both_directions_and_brokers() {
    let c = policy();
    let d = Decisions::new(&c).unwrap();
    for side in [1, -1] {
        let mut f = fresh(&d);
        let mut p = Paper::default();
        let mut sizes = vec![];
        for i in 0..=10 {
            let t = T + i * 60;
            let price = 100.
                - f64::from(side)
                    * match i {
                        0..=1 => 0.,
                        2..=3 => 2.25,
                        _ => 4.25,
                    };
            if i == 0 {
                f.edge(&d, t as f64, admit(side, 1, t)).unwrap();
            } else {
                let edges = match i {
                    8 => vec![release(t, 4)],
                    10 => vec![release(t, 10)],
                    _ => vec![],
                };
                close(&d, &mut f, price, edges);
            }
            if let Some(ticket) = &f.pending {
                let order = ticket.order.clone();
                let mut connected = copy(&f);
                let step = confirm(&d, &mut f, &mut p, t + 1, price);
                let x = Receipt {
                    order_id: order.id,
                    lots: order.lots,
                    price,
                    fee: step.fills[0].fee,
                    at: t + 1,
                    visible_at: t + 1,
                };
                let received = connected.external(&d, &[x], (t + 1) as f64).unwrap();
                assert_eq!(step, received);
                assert_eq!(
                    serde_json::to_value(&f).unwrap(),
                    serde_json::to_value(connected).unwrap()
                );
                sizes.push(order.lots * if order.action.increase() { 1 } else { -1 });
            }
        }
        assert_eq!(sizes, [4, 3, 2, -3, -6]);
        assert!(f.active.is_none());
        assert_eq!((f.stats.completed, f.stats.fills), (1, 5));
    }
}
#[test]
fn warmup_duplicates_and_future_events_cannot_open_or_reopen() {
    let c = policy();
    let d = Decisions::new(&c).unwrap();
    let mut f = fresh(&d);
    assert!(f.edge(&d, T as f64, admit(1, 0, T - 60)).unwrap().is_none());
    assert!(f.edge(&d, T as f64, admit(1, 1, T + 60)).is_err());
    f.edge(&d, T as f64, admit(1, 1, T)).unwrap();
    assert!(f.edge(&d, T as f64, admit(1, 1, T)).unwrap().is_none());
    assert_eq!(f.balance.lots, 0);
    let cancel = f.edge(&d, T as f64, release(T, 10)).unwrap().unwrap();
    assert_eq!(cancel.cancelled, [1]);
    assert!(f.pending.is_none() && f.active.is_none());
    assert!(f.edge(&d, T as f64, release(T, 10)).unwrap().is_none());
    assert!(f.edge(&d, T as f64, admit(1, 1, T)).unwrap().is_none());
}
#[test]
fn paper_requires_available_volume_and_external_requires_full_receipt() {
    let c = policy();
    let d = Decisions::new(&c).unwrap();
    let mut f = fresh(&d);
    let mut p = Paper::default();
    f.edge(&d, T as f64, admit(1, 1, T)).unwrap();
    let x = Receipt {
        order_id: 1,
        lots: 2,
        price: 100.,
        fee: 0.08,
        at: T + 1,
        visible_at: T + 1,
    };
    assert!(
        f.external(&d, std::slice::from_ref(&x), (T + 1) as f64)
            .is_err()
    );
    assert!(
        f.external(
            &d,
            &[Receipt {
                order_id: 2,
                lots: 4,
                ..x.clone()
            }],
            (T + 1) as f64
        )
        .is_err()
    );
    assert!(
        p.print(&d, &mut f, T * 1_000_000, 100., 10., true)
            .unwrap()
            .is_none()
    );
    assert!(
        p.print(&d, &mut f, (T + 1) * 1_000_000, 100., 2., false)
            .unwrap()
            .is_none()
    );
    assert_eq!(f.balance.lots, 0);
    let mut restored = copy(&f);
    let mut p: Paper = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
    let r = confirm(&d, &mut restored, &mut p, T + 2, 101.);
    assert_eq!(r.fills[0].price, 100.5);
    let x2 = Receipt {
        price: 101.,
        at: T + 2,
        visible_at: T + 2,
        ..x.clone()
    };
    f.external(&d, &[x, x2], (T + 2) as f64).unwrap();
    assert_eq!(restored.basis(&d), f.basis(&d));
    assert!(f.external(&d, &[], (T + 2) as f64).is_err());
}
#[test]
fn passive_net_target_is_a_floor_even_when_live_receipt_is_worse() {
    let c = policy();
    let d = Decisions::new(&c).unwrap();
    let mut f = fresh(&d);
    let mut p = Paper::default();
    f.edge(&d, T as f64, admit(1, 1, T)).unwrap();
    confirm(&d, &mut f, &mut p, T + 1, 100.);
    close(&d, &mut f, 105., vec![]);
    assert!(f.pending.is_none());
    close(&d, &mut f, 105., vec![]);
    let limit = f.pending.as_ref().unwrap().limit.unwrap();
    let x = Receipt {
        order_id: 2,
        lots: 4,
        price: limit - 0.05,
        fee: 0.2,
        at: T + 120,
        visible_at: T + 120,
    };
    assert!(f.external(&d, &[x], (T + 120) as f64).is_err());
    assert_eq!(f.balance.lots, 4);
    assert_eq!(
        p.instant(&d, &mut f).unwrap().unwrap().fills[0].price,
        limit
    );
    assert!(f.active.is_none());
}
#[test]
fn no_retroactive_fill_when_release_beats_an_add() {
    let c = policy();
    let d = Decisions::new(&c).unwrap();
    let mut f = fresh(&d);
    let mut p = Paper::default();
    f.edge(&d, T as f64, admit(1, 1, T)).unwrap();
    confirm(&d, &mut f, &mut p, T + 1, 100.);
    close(&d, &mut f, 97., vec![]);
    close(&d, &mut f, 97., vec![]);
    assert_eq!(f.pending.as_ref().unwrap().order.action, Action::Add);
    let step = f
        .edge(&d, (T + 120) as f64, release(T + 120, 10))
        .unwrap()
        .unwrap();
    assert_eq!(step.cancelled, [2]);
    assert_eq!(step.orders[0].lots, 4);
}

#[tokio::test]
async fn durable_intents_and_receipts_are_isolated_and_never_replayed() -> Result<()> {
    use crate::{
        domain::Bar,
        storage::Store,
        trading::{Identity, LayeredBook, simulated_receipts},
        workspace::Access,
    };
    use serde_json::json;
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let key = Identity {
        workspace: "demo".into(),
        account: "test-book".into(),
        exchange: "gate".into(),
        environment: "paper".into(),
        symbol: "ETH_USDT".into(),
    };
    let open = || LayeredBook::open(&db, key.clone(), "scope".into());
    let mut book = open().await?;
    assert!(open().await.is_err());
    let c = policy();
    let d = Decisions::new(&c)?;
    let mut f = fresh(&d);
    let mut p = Paper::default();
    let bar = Bar {
        ts: T,
        open: 100.,
        high: 100.,
        low: 100.,
        close: 100.,
        ..Default::default()
    };
    let first = f.edge(&d, T as f64, admit(-1, 1, T))?.unwrap();
    book.save(&d, &f, Some(&p), json!({}), &[(bar, first, vec![])])
        .await?;
    assert!(book.restore(&mut fresh(&d)).await.is_err());
    let step = confirm(&d, &mut f, &mut p, T + 1, 100.);
    let confirmations = simulated_receipts(&step);
    book.save(&d, &f, Some(&p), json!({}), &[(bar, step, confirmations)])
        .await?;
    assert!(book.restore(&mut fresh(&d)).await.is_err());
    let a = Access {
        workspace: "demo".into(),
        role: "editor".into(),
    };
    let other = Access {
        workspace: "elsewhere".into(),
        role: "editor".into(),
    };
    assert!(
        db.desk_activity(&other, &key.account, None)
            .await?
            .is_none()
    );
    let activity = db.desk_activity(&a, &key.account, None).await?.unwrap();
    assert_eq!(activity["view"]["short_lots"], 4);
    assert_eq!(activity["requirements"]["matching"]["fills"], 1);
    assert_eq!(activity["steps"].as_array().unwrap().len(), 2);
    let signal = f.edge(&d, (T + 30) as f64, release(T + 30, 10))?.unwrap();
    let filled = confirm(&d, &mut f, &mut p, T + 31, 99.);
    let rows = [
        (bar, signal, vec![]),
        (bar, filled.clone(), simulated_receipts(&filled)),
    ];
    book.save(&d, &f, Some(&p), json!({}), &rows).await?;
    assert!(book.save(&d, &f, Some(&p), json!({}), &rows).await.is_err());
    drop(book);
    let mut resumed = fresh(&d);
    let book = open().await?;
    book.restore(&mut resumed).await?;
    assert_eq!(resumed.balance.cash, f.balance.cash);
    assert_eq!(resumed.stats.completed, 1);
    assert_eq!(resumed.sequence, 2);
    assert!(resumed.edge(&d, T as f64, admit(-1, 1, T))?.is_none());
    let activity = db.desk_activity(&a, &key.account, None).await?.unwrap();
    assert_eq!(activity["steps"].as_array().unwrap().len(), 4);
    assert_eq!(activity["view"]["short_lots"], 0);
    Ok(())
}

#[test]
fn expiry_and_new_signal_keep_the_observation_and_decision_times_distinct() -> Result<()> {
    use crate::engine::layered::path::Wait;
    let c = policy();
    let d = Decisions::new(&c)?;
    let mut f = fresh(&d);
    let mut p = Paper::default();
    f.edge(&d, T as f64, admit(-1, 1, T))?;
    confirm(&d, &mut f, &mut p, T + 1, 100.);
    let b = f.active.as_mut().unwrap();
    b.releasing = true;
    b.wait = Some(Wait {
        price: 101.,
        expires: (T + 60) as f64,
    });
    let mut timer = copy(&f);
    let visible = (T + 50) as f64 + 0.21;
    let Edge::Admit(mut next) = admit(1, 2, T + 50) else {
        unreachable!()
    };
    next.stop_at = visible;
    f.edge(&d, visible, Edge::Admit(next))?;
    let order = f.pending.as_ref().unwrap();
    assert_eq!(order.requested, (T + 50) as f64);
    assert_eq!(order.visible, visible);
    assert_eq!(order.order.action, Action::Close);
    assert!(timer.timeout(&d, (T + 59) as f64)?.is_none());
    assert!(timer.timeout(&d, (T + 60) as f64 + 0.2)?.is_some());
    assert_eq!(timer.pending.as_ref().unwrap().requested, (T + 60) as f64);
    assert!(timer.timeout(&d, (T + 61) as f64)?.is_none());
    Ok(())
}
