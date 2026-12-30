use super::*;
use crate::{
    domain::Bar,
    market::funding::{Feed, Outcome, Rate, Update, Waiting},
    storage::Store,
    trading::{ExternalFill, Identity, LayeredBook},
    workspace::Access,
};
use serde_json::json;

fn matching(d: &Decisions<'_>) -> Result<Portfolio> {
    let t = T - 60;
    Portfolio::new(
        d,
        Flow::new(
            d,
            t,
            100.,
            [[(t - 60) as f64, 100.], [t as f64, 100.]].into(),
        )?,
    )
}
fn cutoff(at: i64) -> Bar {
    Bar {
        ts: at,
        open: 100.,
        high: 100.,
        low: 100.,
        close: 100.,
        mark: Some(100.),
        ..Default::default()
    }
}
fn identity(d: &Decisions<'_>) -> Identity {
    let inst = d.cfg.context.instrument();
    Identity {
        exchange: inst.exchange,
        symbol: inst.symbol,
        account: "desk-late".into(),
        environment: "paper".into(),
        workspace: "demo".into(),
    }
}
fn receipt(id: u64, n: i64, t: i64) -> ExternalFill {
    ExternalFill {
        id: format!("r-{n}-{t}"),
        receipt: Receipt {
            order_id: id,
            at: t,
            visible_at: T + 3,
            lots: n,
            price: 100.,
            fee: 0.01,
        },
    }
}
fn published(seen: i64) -> Update {
    Update {
        at: T,
        seen,
        outcome: Outcome::Published(Rate {
            posted: T,
            value: 0.001,
            mark: Some(100.),
        }),
    }
}

#[tokio::test]
async fn layered_funding_snapshot_counts_only_fills_at_or_before_cutoff() -> Result<()> {
    for early in [0, 1, 2, 3] {
        let temp = tempfile::tempdir()?;
        let db = Store::open(temp.path()).await?;
        let policy = hedge_profile();
        let d = Decisions::new(&policy)?;
        let key = identity(&d);
        let mut book = LayeredBook::open(&db, key, "probe".into()).await?;
        let (feed, mut worker) = Feed::channel(&policy.context.instrument());
        book.use_funding(feed)?;
        let mut p = matching(&d)?;
        let entry = p.edge(&d, (T - 3) as f64, admit(1, 1, T - 3))?.unwrap();
        let order = &entry.orders[0];
        let lots = order.remaining();
        assert_eq!(lots, 4);
        let mut rows = vec![receipt(order.id, lots - early, T + 2)];
        if early > 0 {
            rows.insert(0, receipt(order.id, early, T - 1));
        }
        let actual: Vec<_> = rows.iter().map(|v| v.receipt.clone()).collect();
        let report = p.primary.exchange_report(&d, &actual, (T + 3) as f64)?;
        book.before_report(&p, d.lot, &rows);
        p.accept(&d, report)?;
        assert_eq!(p.positions(), [4, 0]);
        book.financing(&d, &mut p, cutoff(T))?;
        if early > 0 {
            let req = worker.requests.try_recv()?;
            assert!(req.need_mark);
            assert_eq!(req.at, T);
            worker.updates.send(published(T + 30))?;
        }
        assert!(worker.requests.try_recv().is_err());
        book.apply_funding(&d, &mut p, T + 30)?;
        assert!((p.stats().funding - early as f64 * 0.1).abs() < 1e-9);
    }
    Ok(())
}

#[tokio::test]
async fn layered_funding_continues_idle_samples_and_reconciles_after_stop() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    let policy = hedge_profile();
    let d = Decisions::new(&policy)?;
    let inst = policy.context.instrument();
    let key = identity(&d);
    let mut book = LayeredBook::open(&db, key.clone(), "probe".into()).await?;
    let mut p = matching(&d)?;
    let (feed, worker) = Feed::channel(&inst);
    book.use_funding(feed)?;
    let mut paper = Paper::default();
    p.edge(&d, (T - 60) as f64, admit(1, 1, T - 60))?;
    p.edge(&d, (T - 60) as f64, admit(-1, 2, T - 60))?;
    p.print(&d, &mut paper, observed(T - 59, 5.), 2)?;
    p.print(&d, &mut paper, observed(T - 58, 1.), 2)?;
    let initial = p.primary.samples;
    let balance = p.point(&d, (T - 57) as f64).cash;
    for n in 0..=3 {
        let at = T + 60 * n;
        book.financing(&d, &mut p, cutoff(at))?;
        if n == 0 {
            p.sample(
                &d,
                [T as f64, 100., (T - 59) as f64, 100.],
                100.,
                None,
                vec![],
            )?;
            worker.updates.send(Update {
                at: T,
                seen: T + 9,
                outcome: Outcome::Pending(Waiting::Publication),
            })?;
        } else {
            p.idle(&d, at as f64, 100., None, vec![])?;
        }
        assert_eq!(p.primary.last_close, at);
        assert_eq!(p.primary.samples, initial + 1 + n as u64);
        assert_eq!(p.stats().funding, 0.);
        book.save(&d, &p, Some(&paper), json!({}), &[]).await?;
    }
    assert_eq!(p.positions(), [4, 2]);
    drop(book);
    sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label) VALUES('a','demo',?,'paper','fixture')")
       .bind(&key.exchange).execute(&db.app).await?;
    sqlx::query("INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES('s','demo','a',1,'{}','{}')").execute(&db.app).await?;
    sqlx::query(
        "INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote)
        VALUES('late','s','demo','a',?,'stopped',1,0)",
    )
    .bind(&key.symbol)
    .execute(&db.app)
    .await?;
    assert_eq!(db.funding_sources(Some("late")).await?, vec![key.clone()]);
    assert!(db.unsettled(&key).await?[0].1.expected);
    for _ in 0..2 {
        assert!(
            db.record_funding(&key, &inst, published(T + 205))
                .await?
                .is_none()
        );
    }
    let access = Access {
        workspace: key.workspace.clone(),
        role: "editor".into(),
    };
    let q = db
        .desk_activity(&access, &key.account, None)
        .await?
        .unwrap();
    assert_eq!(q["funding"]["pending"], 0);
    assert!((q["view"]["cash"].as_f64().unwrap() - (balance - 0.2)).abs() < 1e-8);
    assert_eq!(q["stats"]["funding"], 0.2);
    assert_eq!(q["legs"][0]["position"]["funding"], 0.4);
    assert_eq!(q["legs"][1]["position"]["funding"], -0.2);
    assert_eq!(q["view"]["last_ts"], T + 180);
    let state: String = sqlx::query_scalar("SELECT state FROM desk_tasks")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(state, "stopped");
    Ok(())
}

#[tokio::test]
async fn funding_wait_allows_open_and_close_without_charging_the_new_side() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let cfg = hedge_profile();
    let d = Decisions::new(&cfg)?;
    let mut book = LayeredBook::open(&db, identity(&d), "pending".into()).await?;
    let (feed, mut worker) = Feed::channel(&cfg.context.instrument());
    book.use_funding(feed)?;
    let mut p = matching(&d)?;
    let mut paper = Paper::default();
    p.edge(&d, (T - 58) as f64, admit(1, 1, T - 58))?;
    p.print(&d, &mut paper, observed(T - 57, 4.), 1)?;
    assert_eq!(p.positions(), [4, 0]);
    book.financing(&d, &mut p, cutoff(T))?;
    p.sample(
        &d,
        [T as f64, 100., (T - 59) as f64, 100.],
        100.,
        None,
        vec![],
    )?;
    assert_eq!(worker.requests.try_recv()?.at, T);
    worker.updates.send(Update {
        at: T,
        seen: T + 7,
        outcome: Outcome::Pending(Waiting::Publication),
    })?;
    book.apply_funding(&d, &mut p, T + 7)?;
    let entry = p.edge(&d, (T + 8) as f64, admit(-1, 2, T + 8))?.unwrap();
    assert_eq!(entry.orders[0].remaining(), 2);
    p.print(&d, &mut paper, observed(T + 9, 2.), 2)?;
    assert_eq!(p.positions(), [4, 2]);
    let exit = p.edge(&d, (T + 10) as f64, release(T + 10, 10))?.unwrap();
    assert_eq!(exit.orders[0].remaining(), 4);
    p.print(&d, &mut paper, observed(T + 11, 4.), 3)?;
    assert_eq!(p.positions(), [0, 2]);
    assert_eq!(p.stats().fills, 3);
    assert_eq!(p.stats().funding, 0.);
    let cash = p.point(&d, (T + 12) as f64).cash;
    worker.updates.send(published(T + 70))?;
    book.apply_funding(&d, &mut p, T + 70)?;
    assert_eq!(p.stats().funding, 0.4);
    assert_eq!(p.leg(1).balance.funds, 0.);
    assert_eq!(p.stats().fills, 3);
    assert!((p.point(&d, (T + 70) as f64).cash - (cash - 0.4)).abs() < 1e-8);
    Ok(())
}

#[tokio::test]
async fn dual_account_settles_second_bill_after_stop_without_replaying_a_trade() -> Result<()> {
    use crate::market::funding::{Binding, Cash, Proof};
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    let cfg = hedge_profile();
    let d = Decisions::new(&cfg)?;
    let key = Identity {
        environment: "recorded".into(),
        ..identity(&d)
    };
    let inst = cfg.context.instrument();
    let mut book = LayeredBook::open(&db, key.clone(), "account-probe".into()).await?;
    let (mut feed, mut worker) = Feed::channel(&inst);
    let binding = Binding {
        account: "a".into(),
        verified: "original".into(),
        revision: 1,
        environment: "live".into(),
    };
    feed.binding = Some(binding.clone());
    book.use_funding(feed)?;
    sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,credential_ref)
        VALUES('a','demo',?,'live','fixture','original','fixture-ref')").bind(&key.exchange).execute(&db.app).await?;
    sqlx::query(
        "INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
        VALUES('s','demo','a',1,'{}','{}')",
    )
    .execute(&db.app)
    .await?;
    sqlx::query(
        "INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote)
        VALUES('late','s','demo','a',?,'running',1,1)",
    )
    .bind(&key.symbol)
    .execute(&db.app)
    .await?;
    let mut p = matching(&d)?;
    let mut paper = Paper::default();
    p.edge(&d, (T - 60) as f64, admit(1, 1, T - 60))?;
    p.edge(&d, (T - 60) as f64, admit(-1, 2, T - 60))?;
    p.print(&d, &mut paper, observed(T - 59, 5.), 2)?;
    p.print(&d, &mut paper, observed(T - 58, 1.), 2)?;
    assert_eq!(p.positions(), [4, 2]);
    let before = p.point(&d, (T - 57) as f64).cash;
    book.financing(&d, &mut p, cutoff(T))?;
    p.sample(
        &d,
        [T as f64, 100., (T - 59) as f64, 100.],
        100.,
        None,
        vec![],
    )?;
    book.save(&d, &p, None, json!({}), &[]).await?;
    assert_eq!(worker.requests.try_recv()?.account_legs, 2);
    let a = Access {
        workspace: key.workspace.clone(),
        role: "editor".into(),
    };
    let first = Update {
        at: T,
        seen: T + 3,
        outcome: Outcome::Paid(Cash {
            amount: 0.321,
            posted_ms: T * 1000 + 541,
            rows: 1,
            proof: Proof::AccountBook,
            full_hour: false,
            reference: [1; 32],
        }),
    };
    let result = db.own_payment(&key, &binding, T, first.outcome).await?;
    assert_eq!(result, first.outcome);
    worker.updates.send(first)?;
    worker.updates.send(first)?;
    assert!(book.apply_funding(&d, &mut p, T + 5)?);
    book.save(&d, &p, None, json!({}), &[]).await?;
    let partial = db.desk_activity(&a, &key.account, None).await?.unwrap();
    assert_eq!(partial["funding"]["partial"]["amount"], 0.321);
    assert_eq!(partial["funding"]["pending"], 1);
    assert_eq!(partial["stats"]["funding"], 0.321);
    assert!((p.point(&d, (T + 6) as f64).cash - (before - 0.321)).abs() < 1e-8);
    drop(book);
    sqlx::query("UPDATE desk_tasks SET state='reconcile'")
        .execute(&db.app)
        .await?;
    let stored = db.unsettled(&key).await?;
    assert_eq!(stored[0].1.previous, Some([1; 32]));
    let both = Update {
        at: T,
        seen: T + 61,
        outcome: Outcome::Paid(Cash {
            amount: 0.174,
            posted_ms: T * 1000 + 4999,
            rows: 2,
            proof: Proof::AccountBook,
            full_hour: false,
            reference: [2; 32],
        }),
    };
    for _ in 0..2 {
        assert_eq!(db.record_funding(&key, &inst, both).await?, None);
    }
    let final_state = db.desk_activity(&a, &key.account, None).await?.unwrap();
    assert_eq!(final_state["funding"]["pending"], 0);
    assert_eq!(final_state["funding"]["last"]["shared"], true);
    assert_eq!(final_state["funding"]["last"]["rows"], 2);
    assert!((final_state["view"]["cash"].as_f64().unwrap() - (before - 0.174)).abs() < 1e-8);
    assert!((final_state["stats"]["funding"].as_f64().unwrap() - 0.174).abs() < 1e-8);
    assert_eq!(partial["legs"], final_state["legs"]);
    assert_eq!(partial["steps"], final_state["steps"]);
    assert_eq!(partial["view"]["last_ts"], final_state["view"]["last_ts"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_funding_owners")
            .fetch_one(&db.app)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM desk_tasks")
            .fetch_one(&db.app)
            .await?,
        "reconcile"
    );

    // After the fixture has been reconciled, take the actual upgrade snapshot.
    // Neither restoring it nor replaying a late notification may create another fee.
    sqlx::query("UPDATE desk_tasks SET state='stopped' WHERE id='late'")
        .execute(&db.app)
        .await?;
    let backup = tempfile::tempdir()?;
    let archive = backup.path().join("summary");
    let restored = backup.path().join("restored");
    crate::storage::backup::summary_snapshot(root.path(), &archive, false).await?;
    crate::storage::backup::restore(&archive, &restored).await?;
    let copy = Store::open(&restored).await?;
    assert!(restored.join("TRADING_DISABLED").is_file());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT task_id FROM desk_funding_owners WHERE exchange=? AND environment='live'
         AND verified_id='original' AND symbol=? AND cutoff=?"
        )
        .bind(&key.exchange)
        .bind(&key.symbol)
        .bind(T)
        .fetch_one(&copy.app)
        .await?,
        "late"
    );
    assert_eq!(copy.record_funding(&key, &inst, both).await?, None);
    let after_restore = copy.desk_activity(&a, &key.account, None).await?.unwrap();
    for field in ["funding", "stats", "legs", "view"] {
        assert_eq!(after_restore[field], final_state[field]);
    }
    Ok(())
}
