use super::*;
mod funding;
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
    check_fills(policy(), 1);
}

#[test]
fn fractional_principal_does_not_forget_the_first_unit_or_round_above_add_limit() {
    use crate::engine::layered::Reserve;
    use crate::strategy::layers::{LotRounding, NotionalLimit, Principal};
    let mut c = policy();
    c.allocation.principal = Some(Principal {
        base_usdt: 1000.,
        rounding: LotRounding::Down,
        notional: NotionalLimit::Scaled,
        scale_targets: true,
        scale_budget: true,
    });
    c.costs.simulation.capital = 1500.;
    c.allocation.pilot = 10.;
    let Edge::Admit(r) = admit(1, 1, T) else {
        panic!()
    };
    let d = Decisions::new(&c).unwrap();
    let mut plan = d.pilot(&r.entry, 1500., 0.).unwrap().unwrap();
    assert_eq!(plan.first, 1);
    plan.choices.add_multiple = Some(2.);
    let reserve = Reserve {
        quote: 98.,
        mark: 98.,
        stop: 88.,
        equity: 1500.,
        held_lots: 1,
        value: 100.,
        pilot_price: 100.,
        funding: 0.,
    };
    assert_eq!(d.addition(&plan, &r.entry, &reserve, false), 2);
    let mut restored: crate::engine::layered::Plan =
        serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
    restored.choices.add_multiple = Some(1.);
    assert_eq!(d.addition(&restored, &r.entry, &reserve, false), 1);
    restored.choices.add_multiple = Some(0.);
    assert_eq!(d.addition(&restored, &r.entry, &reserve, false), 0);
    c.costs.simulation.capital = 500.;
    let d = Decisions::new(&c).unwrap();
    assert!(d.pilot(&r.entry, 500., 0.).unwrap().is_none());
}

#[test]
fn principal_preserves_buy_add_and_reduce_units_on_both_brokers() {
    use crate::strategy::layers::{LotRounding, NotionalLimit, Principal};
    let mut c = policy();
    c.allocation.principal = Some(Principal {
        base_usdt: 1000.,
        rounding: LotRounding::Exact,
        notional: NotionalLimit::Scaled,
        scale_targets: true,
        scale_budget: true,
    });
    c.costs.simulation.capital = 3000.;
    check_fills(c.clone(), 3);
    c.context.cap = 0.;
    c.allocation.principal.as_mut().unwrap().notional = NotionalLimit::None;
    check_fills(c, 3);
}

fn check_fills(c: Policy, k: i64) {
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
        assert_eq!(sizes, [4, 3, 2, -3, -6].map(|v| v * k));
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
    let mut f = Portfolio::new(&d, fresh(&d))?;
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
    assert!(
        book.restore(&mut Portfolio::new(&d, fresh(&d))?)
            .await
            .is_err()
    );
    let step = confirm(&d, &mut f.primary, &mut p, T + 1, 100.);
    let confirmations = simulated_receipts(&step);
    book.save(&d, &f, Some(&p), json!({}), &[(bar, step, confirmations)])
        .await?;
    assert!(
        book.restore(&mut Portfolio::new(&d, fresh(&d))?)
            .await
            .is_err()
    );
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
    let filled = confirm(&d, &mut f.primary, &mut p, T + 31, 99.);
    let rows = [
        (bar, signal, vec![]),
        (bar, filled.clone(), simulated_receipts(&filled)),
    ];
    book.save(&d, &f, Some(&p), json!({}), &rows).await?;
    assert!(book.save(&d, &f, Some(&p), json!({}), &rows).await.is_err());
    drop(book);
    let mut resumed = Portfolio::new(&d, fresh(&d))?;
    let book = open().await?;
    book.restore(&mut resumed).await?;
    assert_eq!(resumed.primary.balance.cash, f.primary.balance.cash);
    assert_eq!(resumed.stats().completed, 1);
    assert_eq!(resumed.primary.sequence, 2);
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

fn hedge_profile() -> Policy {
    let mut c = policy();
    c.hedge = true;
    c.context.cap = 600.;
    c.allocation.pilot = 100.;
    c.allocation.pilot_risk_share = 1.;
    c
}
fn observed(t: i64, units: f64) -> Trade {
    Trade {
        micros: t * 1_000_000,
        price: 100.,
        units,
        first: false,
    }
}
#[test]
fn missing_tail_estimates_only_units_without_prints() -> Result<()> {
    let mut cfg = hedge_profile();
    cfg.costs.allow_open_fallback = false;
    let d = Decisions::new(&cfg)?;
    let mut p = Portfolio::new(&d, fresh(&d))?;
    let mut paper = Paper::default();
    let s = p.edge(&d, T as f64, admit(1, 1, T))?.unwrap();
    assert_eq!(s.orders[0].remaining(), 4);
    assert!(p.print(&d, &mut paper, observed(T + 1, 1.), 1)?.is_empty());
    let mut bar = observed(T + 2, 0.);
    bar.price = 120.;
    assert!(paper.estimate(&d, &p.primary, bar)?.is_none());
    bar.first = true;
    let r = paper.estimate(&d, &p.primary, bar)?.unwrap();
    let expected = d.execution_price(100., 1.) + 3. * d.execution_price(120., 1.);
    assert_eq!(r.value, expected);
    assert_eq!(r.fee, expected * d.fee);
    Ok(())
}
#[test]
fn shared_wallet_reserves_first_trigger_and_never_reuses_a_print() -> Result<()> {
    for first in [-1, 1] {
        let cfg = hedge_profile();
        let d = Decisions::new(&cfg)?;
        let mut p = Portfolio::new(&d, fresh(&d))?;
        let mut paper = Paper::default();
        for (id, side, lots) in [(1, first, 4), (2, -first, 2)] {
            let s = p.edge(&d, T as f64, admit(side, id, T))?.unwrap();
            assert_eq!(s.orders[0].id, id as u64);
            assert_eq!(s.orders[0].remaining(), lots);
        }
        assert_eq!(p.exposure(&d).0, 600.);
        assert_eq!(p.positions(), [0, 0]);
        let s = p.print(&d, &mut paper, observed(T + 1, 5.), 2)?;
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].fills[0].order_id, 1);
        assert_eq!(p.exposure(&d).0, 600.);
        let s = p.print(&d, &mut paper, observed(T + 2, 1.), 2)?;
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].fills[0].order_id, 2);
        let point = p.point(&d, (T + 2) as f64);
        let positions = if first == 1 { [4, 2] } else { [2, 4] };
        assert_eq!(p.positions(), positions);
        assert_eq!([point.long_lots, point.short_lots], positions);
        assert!((point.equity - (1000. - 600. * d.fee)).abs() < 1e-8);
        assert!((point.cash - point.equity).abs() < 1e-8);
        p.edge(&d, (T + 3) as f64, release(T + 3, 5))?;
        assert_eq!(p.exposure(&d).0, 600.);
        p.print(&d, &mut paper, observed(T + 4, 2.), 3)?;
        assert_eq!(p.exposure(&d).0, 400.);
        assert_eq!(p.positions(), [2, 2]);
        assert_eq!(p.stats().fills, 3);
        let mut recovered: Portfolio = serde_json::from_slice(&serde_json::to_vec(&p)?)?;
        assert_eq!(recovered.positions(), [2, 2]);
        assert!(
            recovered
                .resume(&mut Portfolio::new(&d, fresh(&d))?)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn opposite_side_respects_unfilled_risk_then_reconciles_both_sides() -> Result<()> {
    let mut cfg = hedge_profile();
    cfg.context.cap = 1200.;
    cfg.allocation.budget = 61.;
    let d = Decisions::new(&cfg)?;
    let mut p = Portfolio::new(&d, fresh(&d))?;
    p.edge(&d, T as f64, admit(-1, 1, T))?;
    p.edge(&d, T as f64, admit(1, 2, T))?;
    assert_eq!(p.leg(1).pending.as_ref().unwrap().order.remaining(), 4);
    assert_eq!(p.leg(0).pending.as_ref().unwrap().order.remaining(), 1);
    assert!(p.exposure(&d).1 <= cfg.allocation.budget);
    for (i, id, lots) in [(1, 1, 4), (0, 2, 1)] {
        let t = p.leg(i).pending.as_ref().unwrap();
        let r = Receipt {
            order_id: t.order.id,
            at: T + 1,
            visible_at: T + 1,
            price: 100.,
            lots,
            fee: 0.,
        };
        let report = p.leg(i).exchange_report(&d, &[r], (T + 1) as f64)?;
        assert_eq!(id, report.order_id);
        p.accept(&d, report)?;
        assert!(p.accept(&d, report).is_err());
    }
    assert_eq!(p.positions(), [1, 4]);
    assert!(p.exposure(&d).1 <= cfg.allocation.budget);
    assert_eq!(p.point(&d, T as f64).equity, 1000.);
    assert_eq!(p.stats().fills, 2);
    Ok(())
}

#[test]
fn pooled_margin_and_daily_loss_pause_apply_to_both_sides() -> Result<()> {
    let mut cfg = hedge_profile();
    cfg.context.cap = 1200.;
    cfg.costs.simulation.capital = 185.;
    cfg.risk.daily_losses = 1;
    for first in [-1, 1] {
        let d = Decisions::new(&cfg)?;
        let mut p = Portfolio::new(&d, fresh(&d))?;
        let mut paper = Paper::default();
        p.edge(&d, T as f64, admit(first, 1, T))?;
        p.edge(&d, T as f64, admit(-first, 2, T))?;
        // Gross initial margin + fees fit five lots, never two four-lot pilots.
        assert_eq!(p.exposure(&d).0, 500.);
        p.print(&d, &mut paper, observed(T + 1, 5.), 2)?;
        p.edge(
            &d,
            (T + 2) as f64,
            Edge::Release {
                id: 2,
                at: (T + 2) as f64,
                cumulative: 10,
            },
        )?;
        p.edge(&d, (T + 2) as f64, release(T + 2, 10))?;
        p.print(&d, &mut paper, observed(T + 3, 5.), 4)?;
        assert_eq!(p.positions(), [0, 0]);
        assert_eq!(p.stats().losses, 2);
        let blocked = p
            .edge(&d, (T + 4) as f64, admit(-first, 3, T + 4))?
            .unwrap();
        assert!(blocked.orders.is_empty());
        assert!(serde_json::to_string(&blocked.signal)?.contains("日内连续亏损暂停"));
    }
    Ok(())
}

#[test]
fn shared_liquidation_exhausts_capital_once_and_cancels_the_other_pilot() -> Result<()> {
    let cfg = hedge_profile();
    let d = Decisions::new(&cfg)?;
    for units in [4., 6.] {
        let mut p = Portfolio::new(&d, fresh(&d))?;
        let mut paper = Paper::default();
        p.edge(&d, T as f64, admit(-1, 1, T))?;
        p.edge(&d, T as f64, admit(1, 2, T))?;
        p.print(&d, &mut paper, observed(T + 1, units), 2)?;
        let steps = p.marked(&d, (T + 2) as f64, 700.)?;
        if units == 4. {
            assert!(steps.iter().any(|s| s.cancelled == [2]));
        }
        while let Some((i, t)) = p.pending().first().copied() {
            assert_eq!(t.order.reason, Reason::Maintenance);
            let r = paper.immediate(&d, p.leg(i))?.unwrap();
            p.accept(&d, r)?;
        }
        assert_eq!(p.positions(), [0, 0]);
        let end = p.point(&d, (T + 3) as f64);
        assert_eq!(end.cash, 0.);
        assert_eq!(end.equity, 0.);
        let stats = p.stats();
        assert!((stats.realized - stats.fees + 1000.).abs() < 1e-8);
        assert!(p.legs().all(|f| f.active.is_none()));
    }
    Ok(())
}

#[test]
fn unrepresentable_short_profit_target_is_rejected_before_opening() -> Result<()> {
    for hedge in [false, true] {
        let mut cfg = hedge_profile();
        cfg.hedge = hedge;
        cfg.context.lot_size = 0.001;
        let d = Decisions::new(&cfg)?;
        let mut p = Portfolio::new(&d, fresh(&d))?;
        let step = p.edge(&d, T as f64, admit(-1, 1, T))?.unwrap();
        assert!(step.orders.is_empty() && p.pending().is_empty());
        assert!(serde_json::to_string(&step.signal)?.contains("无法设置净收益保护价"));
        assert_eq!(p.exposure(&d), (0., 0.));
    }
    Ok(())
}

#[tokio::test]
async fn delayed_funding_at_a_dual_close_survives_reduction_without_double_debit() -> Result<()> {
    use crate::{
        domain::Bar,
        market::funding::{Feed, Outcome, Rate, Update, Waiting},
        storage::Store,
        trading::{Identity, LayeredBook},
        workspace::Access,
    };
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    let cfg = hedge_profile();
    let d = Decisions::new(&cfg)?;
    let inst = cfg.context.instrument();
    let key = Identity {
        workspace: "demo".into(),
        account: "late-fee".into(),
        exchange: inst.exchange.clone(),
        symbol: inst.symbol.clone(),
        environment: "paper".into(),
    };
    let mut book = LayeredBook::open(&db, key.clone(), "scope".into()).await?;
    let (feed, mut worker) = Feed::channel(&inst);
    book.use_funding(feed)?;
    let mut p = Portfolio::new(&d, fresh(&d))?;
    let mut paper = Paper::default();
    for (id, side) in [(1, 1), (2, -1)] {
        p.edge(&d, T as f64, admit(side, id, T))?;
    }
    p.print(&d, &mut paper, observed(T + 1, 5.), 2)?;
    p.print(&d, &mut paper, observed(T + 2, 1.), 2)?;
    assert_eq!(p.positions(), [4, 2]);
    let at = T + 3600;
    let mut bar = Bar {
        ts: at,
        open: 100.,
        high: 100.,
        low: 100.,
        close: 100.,
        mark: Some(100.),
        ..Default::default()
    };
    book.financing(&d, &mut p, bar)?;
    assert_eq!(worker.requests.try_recv()?.at, at);
    worker
        .updates
        .send(Update {
            at,
            seen: at + 10,
            outcome: Outcome::Pending(Waiting::Publication),
        })
        .unwrap();
    bar.ts += 60;
    book.financing(&d, &mut p, bar)?;
    book.save(&d, &p, Some(&paper), serde_json::json!({}), &[])
        .await?;
    let access = Access {
        workspace: key.workspace.clone(),
        role: "editor".into(),
    };
    let q = db
        .desk_activity(&access, &key.account, None)
        .await?
        .unwrap();
    assert_eq!(q["funding"]["pending"], 1);
    assert_eq!(q["stats"]["funding"], 0.);
    p.edge(&d, (at + 61) as f64, release(at + 61, 5))?;
    p.print(&d, &mut paper, observed(at + 62, 2.), 3)?;
    assert_eq!(p.positions(), [2, 2]);
    let cash = p.point(&d, (at + 63) as f64).cash;
    for _ in 0..2 {
        worker
            .updates
            .send(Update {
                at,
                seen: at + 100,
                outcome: Outcome::Published(Rate {
                    posted: at,
                    value: 0.01,
                    mark: None,
                }),
            })
            .unwrap();
    }
    bar.ts = at + 120;
    bar.mark = Some(150.);
    book.financing(&d, &mut p, bar)?;
    assert_eq!(p.positions(), [2, 2]);
    assert_eq!(p.leg(0).balance.funds, 4.);
    assert_eq!(p.leg(1).balance.funds, -2.);
    assert_eq!(p.stats().funding, 2.);
    assert!((p.point(&d, bar.ts as f64).cash - cash + 2.).abs() < 1e-8);
    book.save(&d, &p, Some(&paper), serde_json::json!({}), &[])
        .await?;
    let q = db
        .desk_activity(&access, &key.account, None)
        .await?
        .unwrap();
    assert_eq!(q["funding"]["pending"], 0);
    assert_eq!(q["funding"]["last"]["mark"], 100.);
    assert_eq!(q["funding"]["last"]["amount"], 2.);
    Ok(())
}

#[test]
fn delayed_funding_for_old_basket_keeps_new_basket_pnl_intact() -> Result<()> {
    let cfg = policy();
    let d = Decisions::new(&cfg)?;
    let mut p = Portfolio::new(&d, fresh(&d))?;
    let mut paper = Paper::default();
    p.edge(&d, T as f64, admit(1, 20, T))?;
    confirm(&d, &mut p.primary, &mut paper, T + 1, 100.);
    let basis = p.primary.active.as_ref().unwrap().equity;
    let cash = p.primary.balance.cash;
    p.credit_funding(Some(&d), 0, 10, 2., T + 10)?;
    assert_eq!(p.primary.active.as_ref().unwrap().equity, basis - 2.);
    assert_eq!(p.primary.balance.cash, cash - 2.);
    assert_eq!(p.primary.balance.funds, 0.);
    assert_eq!(p.stats().funding, 2.);
    Ok(())
}

#[test]
fn recovery_suppresses_admission_and_releases_only_unsent_reservations() -> Result<()> {
    let cfg = policy();
    let mut d = Decisions::new(&cfg)?;
    let mut portfolio = Portfolio::new(&d, fresh(&d))?;
    let at = T as f64;
    d.risk_only = true;
    let rejected = portfolio.edge(&d, at, admit(1, 1, T))?.unwrap();
    assert!(!rejected.signal.unwrap().allowed);
    assert!(portfolio.pending().is_empty());
    d.risk_only = false;
    assert!(portfolio.edge(&d, at, admit(1, 1, T))?.is_none());
    let pending = portfolio.edge(&d, at + 1., admit(1, 2, T + 1))?.unwrap();
    let id = pending.orders[0].id;
    assert_eq!(portfolio.skip_unsent(&d, id)?.cancelled, [id]);
    assert_eq!(portfolio.positions(), [0, 0]);
    assert!(portfolio.primary.active.is_none() && portfolio.pending().is_empty());
    assert!(portfolio.skip_unsent(&d, id).is_err());
    assert!(portfolio.edge(&d, at + 2., admit(1, 3, T + 2))?.is_some());
    assert_ne!(portfolio.pending()[0].1.order.id, id);
    Ok(())
}

#[test]
fn recovery_fences_late_confirmations_and_queued_entries_but_allows_a_new_pulse() -> Result<()> {
    let cfg = policy();
    let mut d = Decisions::new(&cfg)?;
    let mut f = fresh(&d);
    d.pulse_after_ms = Some(T * 1000 + 900);
    d.admission_after_ms = Some((T + 2) * 1000);
    let late = f.edge(&d, (T + 5) as f64, admit(1, T, T + 5))?.unwrap();
    assert!(!late.signal.unwrap().allowed && f.pending.is_none());
    let Edge::Admit(queued) = admit(1, T + 1, T + 2) else {
        unreachable!()
    };
    f.next = Some(queued);
    assert!(
        !f.drain(&d, (T + 6) as f64)?
            .unwrap()
            .signal
            .unwrap()
            .allowed
    );
    assert!(f.pending.is_none() && f.next.is_none());
    assert!(
        f.edge(&d, (T + 7) as f64, admit(1, T + 6, T + 7))?
            .unwrap()
            .signal
            .unwrap()
            .allowed
    );
    assert!(f.pending.is_some());
    Ok(())
}
