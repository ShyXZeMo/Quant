use super::*;
use crate::{
    market::funding::{Binding, Cash, Feed, Outcome, Proof, Rate, Update, Waiting, Worker},
    storage::Store,
    strategy::Timing,
    workspace::Access,
};
const T: i64 = 1704067200;

fn tick(ts: i64) -> Bar {
    Bar {
        ts,
        open: 100.,
        high: 101.,
        low: 100.,
        close: 101.,
        volume: 3.,
        mark: Some(100.),
        ..Default::default()
    }
}
fn publication(seen: i64) -> Update {
    Update {
        at: T,
        seen,
        outcome: Outcome::Published(Rate {
            posted: T,
            value: 0.001,
            mark: None,
        }),
    }
}
async fn open(db: &Store, recorded: bool, step: u32) -> Result<(Session, Worker)> {
    let mut job: Job = crate::domain::decode(include_bytes!("../../../examples/rising.json"))?;
    job.instrument.exchange = "gate".into();
    job.instrument.symbol = "ETH_USDT".into();
    job.strategy.symbol = job.instrument.symbol.clone();
    job.strategy.period_secs = if step == 60 { 60 } else { 180 };
    job.strategy.timing = Timing::Intrabar;
    job.strategy.first = true;
    job.strategy.warmup = 1;
    job.strategy.clean_warmup = 0;
    job.data.bars.truncate(3);
    let start = T - i64::from(job.strategy.period_secs);
    for (i, b) in job.data.bars.iter_mut().enumerate() {
        b.ts = start + (i as i64 - 2) * 60;
    }
    job.data.trade_from = Some(start);
    let trader = Trader::open(db, "test", "desk-delay", &job, recorded, false).await?;
    let (mut feed, worker) = Feed::channel(&job.instrument);
    if recorded {
        feed.binding = Some(Binding {
            account: "acct".into(),
            verified: "fingerprint".into(),
            revision: 1,
            environment: "live".into(),
        });
    }
    let mut s = Session::ordered(trader, job, step).await?;
    s.use_funding(feed)?;
    let ms = start * 1000 + 900;
    let orders = s.print(tick(start), Some(tick(start)), ms, vec![]).await?;
    assert_eq!(orders.len(), 1);
    Ok((s, worker))
}

async fn held(db: &Store, recorded: bool) -> Result<(Session, Worker)> {
    let (mut s, mut worker) = open(db, recorded, 10).await?;
    let start = s.last();
    let ms = start * 1000 + 900;
    let id = s.image.state.account.orders().next().unwrap().id;
    let fills = vec![ExternalFill {
        id: "entry".into(),
        receipt: crate::engine::Receipt {
            order_id: id,
            price: 101.,
            lots: 3,
            at: start,
            visible_at: start,
            fee: 0.303,
        },
    }];
    s.print(tick(start), None, ms, fills).await?;
    assert_eq!(s.exposure_after(&[])?, [3, 0]);
    for i in 1..=18 {
        let mut bar = tick(start + i * 10);
        if recorded && i == 18 {
            bar.funding_bps = Some(50.);
        }
        s.advance(bar, vec![]).await?;
    }
    assert_eq!(s.image.state.account.stats.funding, 0.);
    assert_eq!(s.last(), T);
    let req = worker.requests.try_recv()?;
    assert_eq!(req.at, T);
    assert_eq!(req.account_legs, u8::from(recorded));
    assert!(!req.need_mark);
    assert!(worker.requests.try_recv().is_err());
    Ok((s, worker))
}

#[tokio::test]
async fn funding_delay_keeps_every_close_and_posts_between_samples_without_new_orders() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let (mut s, worker) = held(&db, false).await?;
    let before = s.trader.view(&s.image);
    worker.updates.send(Update {
        at: T,
        seen: T + 7,
        outcome: Outcome::Pending(Waiting::Publication),
    })?;
    for i in 1..=12 {
        let end = T + 10 * i;
        assert!(s.advance(tick(end), vec![]).await?.is_empty());
        assert_eq!(s.last(), end);
        assert_eq!(s.image.state.samples, before.samples + i as u64);
        assert_eq!(s.image.state.account.cash, before.cash);
    }
    let a = Access {
        workspace: "test".into(),
        role: "editor".into(),
    };
    let state = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(state["funding"]["pending"], 1);
    assert_eq!(state["funding"]["oldest"]["waiting"], "publication");
    let status = db.funding_status(&a, "desk-delay").await?;
    assert_eq!(
        status,
        serde_json::json!({"pending":1,"oldest":{"at":T,"waiting":"publication","delayed":true}})
    );
    let other = Access {
        workspace: "someone_else".into(),
        role: "editor".into(),
    };
    assert!(db.funding_status(&other, "desk-delay").await?.is_null());
    let last = s.last();
    for _ in 0..2 {
        worker.updates.send(publication(T + 125))?;
    }
    s.print(tick(last), None, (T + 125) * 1000 - 1, vec![])
        .await?;
    assert_eq!(s.image.state.account.cash, before.cash);
    s.print(tick(last), None, (T + 125) * 1000, vec![]).await?;
    let state = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(state["funding"]["pending"], 0);
    assert_eq!(state["funding"]["last"]["amount"], 0.3);
    assert_eq!(state["point"]["funding_adjusted"], true);
    assert_eq!(state["point"]["cash"], state["view"]["cash"]);
    assert_eq!(state["stats"]["funding"], 0.3);
    assert_eq!(state["view"]["fills"], before.fills);
    assert_eq!(state["view"]["samples"], before.samples + 12);
    assert_eq!(state["view"]["last_ts"], last);
    assert_eq!(s.exposure_after(&[])?, [3, 0]);
    assert!(s.advance(tick(T + 130), vec![]).await?.is_empty());
    assert_eq!(s.image.state.account.stats.funding, 0.3);
    Ok(())
}

#[tokio::test]
async fn funding_recovery_rechecks_identity_lock_state_and_never_restarts_or_reissues() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let (s, _) = held(&db, true).await?;
    let key = s.trader.key.clone();
    let inst = s.job.instrument.clone();
    sqlx::raw_sql("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id,credential_ref) VALUES('acct','test','gate','live','fixture','fingerprint','test-secret-ref');
    INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES('source','test','acct',1,'{}','{}');
    INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,generation,state,follow,remote)
      VALUES('delay','source','test','acct','ETH_USDT',3,'reconcile',1,1);").execute(&db.app).await?;
    let a = Access {
        workspace: "test".into(),
        role: "editor".into(),
    };
    let before = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    let update = Update {
        at: T,
        seen: T + 300,
        outcome: Outcome::Paid(Cash {
            amount: 0.37891,
            rows: 1,
            posted_ms: T * 1000 + 332,
            proof: Proof::AccountBook,
            full_hour: false,
            reference: [9; 32],
        }),
    };
    assert_eq!(db.funding_sources(None).await?, vec![key.clone()]);
    assert!(db.record_funding(&key, &inst, update).await.is_err());
    drop(s);
    let mut other = inst.clone();
    other.exchange = "binance".into();
    assert!(db.record_funding(&key, &other, update).await.is_err());
    let disabled = tmp.path().join("TRADING_DISABLED");
    std::fs::write(&disabled, "")?;
    assert_eq!(db.record_funding(&key, &inst, update).await?, None);
    std::fs::remove_file(&disabled)?;
    sqlx::query("UPDATE desk_tasks SET state='running'")
        .execute(&db.app)
        .await?;
    assert!(db.funding_sources(None).await?.is_empty());
    assert_eq!(db.record_funding(&key, &inst, update).await?, None);
    assert_eq!(db.unsettled(&key).await?.len(), 1);
    sqlx::query("UPDATE desk_tasks SET state='reconcile'")
        .execute(&db.app)
        .await?;
    let waiting = Update {
        at: T,
        seen: T + 30,
        outcome: Outcome::Pending(Waiting::Statement),
    };
    assert!(
        db.record_funding(&key, &inst, waiting)
            .await?
            .unwrap()
            .expected
    );
    assert!(db.unsettled(&key).await?[0].1.expected);
    // Credential rotation during an in-flight statement read must invalidate it.
    sqlx::query("UPDATE desk_accounts SET revision=2")
        .execute(&db.app)
        .await?;
    assert!(db.record_funding(&key, &inst, update).await?.is_some());
    let frozen = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(frozen["funding"]["oldest"]["waiting"], "identity");
    assert_eq!(frozen["stats"]["funding"], 0.);
    sqlx::query("UPDATE desk_accounts SET revision=1")
        .execute(&db.app)
        .await?;
    assert!(
        db.record_funding(&key, &inst, publication(T + 60))
            .await?
            .is_some()
    );
    let still = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(still["stats"]["funding"], 0.);

    for _ in 0..2 {
        assert_eq!(db.record_funding(&key, &inst, update).await?, None);
    }
    assert!(db.unsettled(&key).await?.is_empty());
    let after = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(after["stats"]["funding"], 0.37891);
    assert_eq!(after["funding"]["last"]["source"], "account_book");
    assert!(after["funding"]["last"].get("reference").is_none());
    assert!(!after.to_string().contains("fingerprint"));
    assert_eq!(after["funding"]["pending"], 0);
    assert_eq!(after["steps"], before["steps"]);
    assert_eq!(after["view"]["fills"], before["view"]["fills"]);
    let pair: (String, i64) = sqlx::query_as("SELECT state,generation FROM desk_tasks")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(pair, ("reconcile".into(), 3));
    Ok(())
}

#[tokio::test]
async fn funding_receipt_can_cross_an_hour_while_the_close_is_delayed() -> Result<()> {
    for early in 0..=2 {
        let tmp = tempfile::tempdir()?;
        let db = Store::open(tmp.path()).await?;
        let (mut s, mut worker) = open(&db, false, 60).await?;
        let id = s.image.state.account.orders().next().unwrap().id;
        let part = |at, lots| ExternalFill {
            id: format!("fill_{at}"),
            receipt: crate::engine::Receipt {
                order_id: id,
                at,
                visible_at: T + 3,
                lots,
                price: 101.,
                fee: 0.101 * lots as f64,
            },
        };
        let mut parts = vec![part(T + 2, 3 - early)];
        if early > 0 {
            parts.insert(0, part(T - 1, early))
        }
        let mut bar = tick(T);
        bar.visible_at = Some(T + 3);
        s.advance(bar, parts).await?;
        assert_eq!(s.exposure_after(&[])?, [3, 0]);
        if early > 0 {
            assert_eq!(worker.requests.try_recv()?.at, T);
            worker.updates.send(publication(T + 30))?;
        }
        assert!(worker.requests.try_recv().is_err());
        s.advance(tick(T + 60), vec![]).await?;
        assert_eq!(s.image.state.account.stats.funding, early as f64 / 10.);
    }
    Ok(())
}

#[tokio::test]
async fn funding_account_push_and_read_race_posts_once_without_advancing_time() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let (mut s, worker) = held(&db, true).await?;
    let before = s.trader.view(&s.image);
    let a = Access {
        workspace: "test".into(),
        role: "editor".into(),
    };
    let inputs = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    for proof in [Proof::AccountPush, Proof::AccountBook, Proof::AccountPush] {
        worker.updates.send(Update {
            at: T,
            seen: T + 2,
            outcome: Outcome::Paid(Cash {
                amount: -0.06258321,
                posted_ms: T * 1000 + 531,
                rows: 1,
                proof,
                full_hour: false,
                reference: [7; 32],
            }),
        })?;
    }
    s.flush_funding(T + 1).await?;
    assert_eq!(s.trader.view(&s.image), before);
    s.flush_funding(T + 2).await?;
    let after = db.desk_activity(&a, "desk-delay", None).await?.unwrap();
    assert_eq!(after["stats"]["funding"], -0.06258321);
    assert_eq!(after["funding"]["last"]["source"], "account_push");
    assert_eq!(after["funding"]["pending"], 0);
    assert_eq!(after["steps"], inputs["steps"]);
    for field in [
        "last_ts",
        "samples",
        "fills",
        "pending",
        "long_lots",
        "short_lots",
    ] {
        assert_eq!(after["view"][field], inputs["view"][field]);
    }
    assert!((after["view"]["cash"].as_f64().unwrap() - before.cash - 0.06258321).abs() < 1e-8);
    assert!(!s.trader.ledger.funding.dirty());
    for i in 1..=12 {
        s.advance(tick(T + i * 10), vec![]).await?;
        assert_eq!(s.last(), T + i * 10);
        assert_eq!(s.image.state.account.stats.funding, -0.06258321);
    }
    Ok(())
}
