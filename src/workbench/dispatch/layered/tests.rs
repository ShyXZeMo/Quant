//! An in-process venue. Every request is intercepted before transport.
use super::*;
use crate::{
    engine::layered::{
        Decisions, Entry,
        path::Reference,
        stream::{Edge, Flow},
    },
    exchange::{credentials::Credentials, private::Client, venue::Venue},
    storage::Store,
    strategy::layers::Profile,
    workspace::Access,
};
use anyhow::bail;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct VenueState {
    last: Value,
    guard: Option<Value>,
    posts: i64,
    get_interruptions: u8,
    receipts_lost: bool,
    snapshot_lost: bool,
    guard_read_lost: bool,
    lots: i64,
    partial: bool,
    sibling: bool,
    clock: i64,
}
impl VenueState {
    fn respond(&mut self, req: &reqwest::Request) -> Result<Value> {
        let path = req
            .url()
            .path()
            .strip_prefix("/api/v4/futures/usdt/")
            .unwrap();
        let body =
            || serde_json::from_slice::<Value>(req.body().unwrap().as_bytes().unwrap()).unwrap();
        Ok(match (req.method().as_str(), path) {
            ("GET", "accounts") if self.get_interruptions > 0 => {
                self.get_interruptions -= 1;
                return Err(crate::exchange::private::ReadUnavailable(0).into());
            }
            ("GET", "accounts") if self.guard.is_some() && !self.snapshot_lost => {
                self.snapshot_lost = true;
                return Err(crate::exchange::private::ReadUnavailable(0).into());
            }
            ("GET", "price_orders") if self.guard.is_some() && !self.guard_read_lost => {
                self.guard_read_lost = true;
                return Err(crate::exchange::private::ReadUnavailable(0).into());
            }
            ("GET", "my_trades") if !self.receipts_lost => {
                self.receipts_lost = true;
                return Err(crate::exchange::private::ReadUnavailable(0).into());
            }
            ("GET", "accounts") => {
                json!({"user":101,"currency":"USDT","unrealised_pnl":"0","total":"1000","available":"900","margin_mode":0,"in_dual_mode":false})
            }
            ("GET", "positions") => {
                let mut rows = vec![];
                if self.sibling {
                    rows.push(json!({"contract":"BTC_USDT","mode":"single","size":2,"entry_price":"40000","pos_margin_mode":"isolated","unrealised_pnl":"0"}));
                }
                if self.lots != 0 {
                    rows.push(json!({"contract":"ETH_USDT","mode":"single","size":self.lots,"entry_price":"100","unrealised_pnl":"0"}));
                }
                Value::Array(rows)
            }
            ("GET", "positions/ETH_USDT") => {
                json!({"contract":"ETH_USDT","mode":"single","lever":"3","pos_margin_mode":"isolated"})
            }
            ("GET", "orders") if self.sibling => json!([{"contract":"BTC_USDT","id":999}]),
            ("GET", "orders") => json!([]),
            ("GET", "price_orders") => {
                let mut rows = self.guard.iter().cloned().collect::<Vec<_>>();
                if self.sibling {
                    rows.push(json!({"id":900,"initial":{"contract":"BTC_USDT"}}));
                }
                Value::Array(rows)
            }
            ("GET", "my_trades") => json!([self.last]),
            ("POST", "orders") => {
                let b = body();
                self.posts += 1;
                let id = 100 + self.posts;
                assert_eq!(b["contract"], "ETH_USDT");
                assert_eq!(b["tif"], "ioc");
                let mut size = b["size"].as_str().unwrap().parse::<i64>()?;
                let open = self.lots == 0;
                assert_eq!(b["reduce_only"], !open);
                if open && self.partial {
                    size /= 2;
                }
                if !open {
                    assert_eq!(self.lots + size, 0);
                    assert_eq!(b["price"], "102");
                }
                self.lots += size;
                self.last = json!({"contract":"ETH_USDT","id":1000+id,"order_id":id,"size":size,
                    "price":if open{"100"}else{"102"},"fee":"0.01","create_time":self.clock});
                json!({"contract":"ETH_USDT","id":id,"text":b["text"]})
            }
            ("POST", "price_orders") => {
                let mut g = body();
                assert!(self.lots > 0 && self.guard.is_none());
                assert_eq!(g["initial"]["close"], true);
                assert_eq!(g["initial"]["reduce_only"], true);
                assert_eq!(g["trigger"]["price"], "88");
                g["id"] = json!(800);
                self.guard = Some(g);
                json!({"id":800})
            }
            ("DELETE", "price_orders/800") => {
                assert_eq!(self.lots, 0);
                assert!(self.guard.take().is_some());
                json!({"id":800})
            }
            _ => bail!("unexpected fixture request: {path}"),
        })
    }
}

async fn run(partial: bool, sibling: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let clock = chrono::Utc::now().timestamp() - 2;
    let state = Arc::new(Mutex::new(VenueState {
        clock,
        partial,
        sibling,
        ..Default::default()
    }));
    let mut api = Client::new(
        Venue::Gate,
        "demo",
        Credentials {
            key: "fixture-account".into(),
            secret: "synthetic-secret".into(),
            passphrase: String::new(),
        },
    )?;
    let server = state.clone();
    api.fixture = Some(Box::new(move |r| server.lock().unwrap().respond(r)));
    let (verified, _) = api.snapshot().await?;
    let access = Access {
        workspace: "desk".into(),
        role: "editor".into(),
    };
    sqlx::query("INSERT INTO workspaces(id) VALUES('desk')")
        .execute(&db.app)
        .await?;
    let account = sqlx::query_as(
        "INSERT INTO desk_accounts(id,workspace,exchange,environment,label,verified_id)
        VALUES('test','desk','gate','demo','fixture',?) RETURNING *",
    )
    .bind(verified)
    .fetch_one(&db.app)
    .await?;
    sqlx::raw_sql("INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES('direct','desk','test',1,'{}','{}');
        INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote)
        VALUES('t','direct','desk','test','ETH_USDT','running',1,1);").execute(&db.app).await?;
    if sibling {
        sqlx::raw_sql("UPDATE desk_tasks SET isolation=json_object('mode','single','budget',500);
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote,isolation)
            VALUES('peer','direct','desk','test','BTC_USDT','running',1,1,json_object('mode','single','budget',300));")
            .execute(&db.app).await?;
    }
    let task = sqlx::query_as("SELECT * FROM desk_tasks WHERE id='t'")
        .fetch_one(&db.app)
        .await?;
    let runner = Runner {
        api: std::sync::Arc::new(api),
        account,
        task: &task,
        db: &db,
        access: &access,
    };
    let p: Profile =
        serde_json::from_str(include_str!("../../../../tests/fixtures/calibrated.json"))?;
    let cfg = p.execution_modules;
    let d = Decisions::new(&cfg)?;
    let t = clock / 60 * 60;
    let inst = Instrument {
        symbol: "ETH_USDT".into(),
        exchange: "gate".into(),
        lot_size: 1.,
        contract_size: 1.,
        tick_size: 0.05,
    };
    let mut f = Portfolio::new(&d, Flow::new(&d, t, 100., [[t as f64, 100.]].into())?)?;
    let at = clock as f64 + 0.236;
    let entry = Entry {
        id: 1,
        at: clock as f64,
        side: 1,
        quote: 100.,
        mark: 100.,
        atr: 1.,
        features: [("edge".into(), 1.)].into(),
    };
    f.edge(
        &d,
        at,
        Edge::Admit(Reference {
            entry,
            stop_at: at,
            stop: 88.,
            units: 10,
        }),
    )?;
    let mut guards = Guards::default();
    // A fresh trade confirming a stale signal must never enter the
    // dispatch ledger, including after an apparently healthy preflight.
    f.primary.active.as_mut().unwrap().reference.entry.at -= 60.;
    let rejected = runner
        .submit_layered(
            &inst,
            &d,
            &f,
            0,
            &mut guards,
            &mut crate::workbench::recovery::Recovery::default(),
        )
        .await;
    assert!(rejected.is_err_and(|e| e.is::<crate::workbench::recovery::Expired>()));
    assert_eq!(state.lock().unwrap().posts, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM desk_dispatch")
        .fetch_one(&db.app)
        .await?;
    assert_eq!(count, 0);
    f.primary.active.as_mut().unwrap().reference.entry.at += 60.;
    let fills = runner
        .submit_layered(
            &inst,
            &d,
            &f,
            0,
            &mut guards,
            &mut crate::workbench::recovery::Recovery::default(),
        )
        .await;
    if partial {
        let err = format!(
            "{:#}",
            fills
                .err()
                .context("partial IOC should require reconciliation")?
        );
        ensure!(err.contains("部分成交"), "{err}");
        assert!(guards.0[0].as_ref().is_some_and(|g| g.lots == 2));
        assert_eq!(f.primary.balance.lots, 0);
        assert!(
            runner
                .submit_layered(
                    &inst,
                    &d,
                    &f,
                    0,
                    &mut guards,
                    &mut crate::workbench::recovery::Recovery::default()
                )
                .await
                .is_err()
        );
        assert_eq!(state.lock().unwrap().posts, 1);
        return Ok(());
    }
    let fills = fills?;
    assert_eq!(fills.len(), 1);
    let receipts = std::slice::from_ref(&fills[0].receipt);
    assert!(f.primary.external(&d, receipts, at - 0.001).is_err());
    f.primary.external(
        &d,
        receipts,
        chrono::Utc::now().timestamp_millis() as f64 / 1000.,
    )?;
    assert_eq!(f.primary.balance.lots, 4);
    {
        // A reconnect with exposure must verify native stops on the same
        // position. Never submit a trade on transient public read failure.
        let mut rec = crate::workbench::recovery::Recovery::new(&db, &task, "gate");
        let check = super::Protection {
            runner: &runner,
            guards: &guards,
            instrument: &inst,
            mode: crate::exchange::private::PositionMode::required(d.cfg.hedge),
            expected: f.positions(),
        };
        rec.begin("逐笔", "断线", clock * 1000).await;
        state.lock().unwrap().get_interruptions = 1;
        rec.audit(Some(&check), clock * 1000, false).await?;
        assert_eq!(state.lock().unwrap().get_interruptions, 0);
        assert_eq!(state.lock().unwrap().posts, 1);
        assert!(state.lock().unwrap().guard.is_some());
        let old = state.lock().unwrap().guard.take();
        assert!(rec.resume(Some(&check), clock * 1000).await.is_err());
        assert!(rec.active());
        state.lock().unwrap().guard = old;
        rec.resume(Some(&check), clock * 1000).await?;
        assert!(!rec.active());
        assert_eq!(state.lock().unwrap().posts, 1);
    }
    let end = clock as f64 + 0.75;
    f.edge(
        &d,
        end,
        Edge::Release {
            id: 1,
            at: end,
            cumulative: 10,
        },
    )?;
    // Exercise the same exchange route with a strict target price.
    let t = f.primary.pending.as_mut().unwrap();
    t.limit = Some(102.);
    t.order.reason = Reason::NetTarget;
    let fills = runner
        .submit_layered(
            &inst,
            &d,
            &f,
            0,
            &mut guards,
            &mut crate::workbench::recovery::Recovery::default(),
        )
        .await?;
    f.primary.external(
        &d,
        std::slice::from_ref(&fills[0].receipt),
        chrono::Utc::now().timestamp_millis() as f64 / 1000.,
    )?;
    assert_eq!(f.primary.balance.lots, 0);
    assert_eq!(f.stats().completed, 1);
    assert!(guards.0.iter().all(Option::is_none));
    let recorded: i64 =
        sqlx::query_scalar("SELECT count(*) FROM desk_dispatch WHERE state='filled'")
            .fetch_one(&db.app)
            .await?;
    assert_eq!(recorded, 2);
    if sibling {
        // The strategy sees flat ETH, but the full wallet must still show BTC.
        let symbol:String = sqlx::query_scalar("SELECT json_extract(snapshot,'$.positions[0].symbol') FROM desk_accounts WHERE id='test'")
            .fetch_one(&db.app).await?;
        assert_eq!(symbol, "BTC_USDT");
        assert_eq!(runner.peers().await?.symbols, ["BTC_USDT"]);
    }
    let venue = state.lock().unwrap();
    assert_eq!(venue.posts, 2);
    assert!(venue.guard.is_none());
    assert!(venue.receipts_lost && venue.snapshot_lost && venue.guard_read_lost);
    Ok(())
}

#[tokio::test]
async fn same_second_receipt_and_prior_stop_are_verified_before_limit_exit() -> Result<()> {
    run(false, false).await
}
#[tokio::test]
async fn partial_ioc_is_protected_and_never_reissued() -> Result<()> {
    run(true, false).await
}

#[tokio::test]
async fn isolated_eth_can_enter_protect_and_exit_while_btc_has_open_orders() -> Result<()> {
    run(false, true).await
}
