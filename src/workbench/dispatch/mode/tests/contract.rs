//! Full startup path with a local signed-request fixture. No exchange hosts
//! or credentials are used. Unexpected paths (including orders) fail the test.
use super::*;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Scenario {
    Change,
    Both,
    Ready,
    NoGrant,
    Expired,
    Drift,
    Lost,
    Stale,
    OverLimit,
    Stops,
}

#[derive(Default)]
struct Book {
    dual: bool,
    isolated: bool,
    lever: [u16; 2],
    posts: Vec<String>,
}
impl Book {
    fn respond(&mut self, req: &reqwest::Request, venue: Venue, case: Scenario) -> Result<Value> {
        let path = req.url().path();
        let query = req.url().query().unwrap_or_default();
        let name = venue.contract("ETH_USDT")?;
        let lev = self.lever;
        let isolated = self.isolated;
        let dual = self.dual;
        let leg = |i: usize| json!({"contract":name,"mode":if dual {["dual_long","dual_short"][i]}else{"single"},"lever":lev[i].to_string(),"pos_margin_mode":if isolated{"isolated"}else{"cross"}});
        let okx = |i: usize| json!({"instId":name,"mgnMode":"isolated","posSide":if dual{["long","short"][i]}else{"net"},"lever":lev[i].to_string()});
        let data = if req.method() == "POST" {
            self.posts.push(path.into());
            if case == Scenario::Lost {
                bail!("fixture receipt missing");
            }
            let bytes = req.body().unwrap().as_bytes().unwrap();
            let parsed = || serde_json::from_slice::<Value>(bytes).unwrap();
            match path {
                "/api/v4/futures/usdt/set_position_mode"
                | "/api/v3/account/set-hold-mode"
                | "/api/v5/account/set-position-mode"
                | "/fapi/v1/positionSide/dual" => {
                    assert_eq!(case, Scenario::Both);
                    assert!(!dual);
                    self.dual = true;
                    return reply(req, venue, true, Case::Switch, &AtomicUsize::new(0));
                }
                "/api/v4/futures/usdt/positions/cross_mode" => {
                    assert_eq!(parsed(), json!({"contract":name,"mode":"ISOLATED"}));
                    self.isolated = true;
                    json!({"contract":name})
                }
                "/api/v4/futures/usdt/positions/ETH_USDT/set_leverage" => {
                    assert!(self.isolated && bytes.is_empty());
                    assert!(query.starts_with("leverage=8&margin_mode=isolated"));
                    let side = usize::from(query.ends_with("dual_short"));
                    if dual {
                        assert!(query.contains("dual_side=dual_"));
                    }
                    if case != Scenario::Stale {
                        self.lever[side] = 8;
                    }
                    json!({"contract":name})
                }
                "/api/v3/account/set-leverage" => {
                    let body = parsed();
                    let side = usize::from(body["posSide"] == "short");
                    assert_eq!(body["symbol"], name);
                    assert_eq!(body["marginMode"], "isolated");
                    assert_eq!(body["leverage"], "8");
                    self.isolated = true;
                    self.lever[side] = 8;
                    json!("success")
                }
                "/api/v5/account/set-leverage" => {
                    let body = parsed();
                    let side = usize::from(body["posSide"] == "short");
                    assert_eq!(body["instId"], name);
                    assert_eq!(body["mgnMode"], "isolated");
                    assert_eq!(body["lever"], "8");
                    self.lever[side] = 8;
                    json!([body])
                }
                "/fapi/v1/marginType" => {
                    assert!(
                        std::str::from_utf8(bytes)?
                            .starts_with("marginType=ISOLATED&symbol=ETHUSDT&")
                    );
                    self.isolated = true;
                    json!({"code":200})
                }
                "/fapi/v1/leverage" => {
                    assert!(
                        self.isolated
                            && std::str::from_utf8(bytes)?
                                .starts_with("leverage=8&symbol=ETHUSDT&")
                    );
                    self.lever = [8, 8];
                    json!({"symbol":name,"leverage":8})
                }
                _ => panic!("unexpected write to {path}"),
            }
        } else {
            assert_eq!(req.method(), "GET");
            match path {
                "/api/v4/futures/usdt/positions/ETH_USDT" => {
                    assert!(!dual);
                    leg(0)
                }
                "/api/v4/futures/usdt/dual_comp/positions/ETH_USDT" => {
                    assert!(dual);
                    json!([leg(1), leg(0)])
                }
                "/api/v3/account/settings" => {
                    json!({"uid":421,"holdMode":if dual{"hedge_mode"}else{"one_way_mode"},"symbolConfigList":[{"symbol":name,"category":"USDT-FUTURES","marginMode":if isolated{"isolated"}else{"crossed"},"leverage":if dual{json!(lev)}else{json!(lev[0])}}]})
                }
                "/api/v5/account/leverage-info" => {
                    if dual {
                        json!([okx(1), okx(0)])
                    } else {
                        json!([okx(0)])
                    }
                }
                "/fapi/v1/symbolConfig" => {
                    json!([{"symbol":name,"leverage":lev[0],"isAutoAddMargin":false,"marginType":if isolated{"ISOLATED"}else{"CROSSED"}}])
                }
                "/fapi/v1/leverageBracket" => {
                    json!({"symbol":name,"brackets":[{"bracket":1,"initialLeverage":if case==Scenario::OverLimit{5}else{20}}]})
                }
                "/api/v4/futures/usdt/price_orders" if case == Scenario::Stops => json!([{}]),
                _ => return reply(req, venue, dual, Case::Matches, &AtomicUsize::new(0)),
            }
        };
        Ok(match venue {
            Venue::Bitget => json!({"code":"00000","data":data}),
            Venue::Okx => json!({"code":"0","data":data}),
            _ => data,
        })
    }
}

async fn check(venue: Venue, case: Scenario) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let mut api = Client::new(
        venue,
        "demo",
        Credentials {
            key: "offline-key".into(),
            secret: "offline-fixture".into(),
            passphrase: if venue.needs_passphrase() {
                "test-pass".into()
            } else {
                String::new()
            },
        },
    )?;
    api.use_margin(&json!({"margin_mode":"isolated"}))?;
    let both = case == Scenario::Both;
    let book = Arc::new(Mutex::new(Book {
        dual: !both,
        isolated: case != Scenario::Change && !both,
        lever: if case == Scenario::Ready {
            [8, 8]
        } else {
            [3, 5]
        },
        posts: vec![],
    }));
    let state = book.clone();
    api.fixture = Some(Box::new(move |req| {
        state.lock().unwrap().respond(req, venue, case)
    }));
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
        VALUES('a','desk',?,'demo','offline',?) RETURNING *",
    )
    .bind(venue.id())
    .bind(verified)
    .fetch_one(&db.app)
    .await?;
    sqlx::raw_sql("INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES('direct-1','desk','a',1,'{}','{}');
        INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote)
        VALUES('t','direct-1','desk','a','ETH_USDT','starting',1,1);
        INSERT INTO desk_live_reviews(review,workspace,account_id,revision,source_id,task_id,generation)
        VALUES('owner','desk','a',1,'direct-1','t',1);").execute(&db.app).await?;
    let task = sqlx::query_as("SELECT * FROM desk_tasks WHERE id='t'")
        .fetch_one(&db.app)
        .await?;
    let to = PositionMode::Dual;
    if both {
        sqlx::query(
            "INSERT INTO desk_mode_switches(task_id,from_mode,to_mode) VALUES('t','single','dual')",
        )
        .execute(&db.app)
        .await?;
    }
    if !matches!(case, Scenario::NoGrant | Scenario::OverLimit) {
        let proposal = api
            .adjustment("a", "ETH_USDT", PositionMode::required(!both), to, 8)
            .await?;
        assert_eq!(proposal.is_none(), case == Scenario::Ready);
        if let Some(change) = proposal {
            sqlx::query("INSERT INTO desk_contract_switches(task_id,proposal) VALUES('t',?)")
                .bind(sqlx::types::Json(change))
                .execute(&db.app)
                .await?;
        }
    }
    if case == Scenario::Expired {
        sqlx::query("UPDATE desk_contract_switches SET created=unixepoch()-181")
            .execute(&db.app)
            .await?;
    }
    if case == Scenario::Drift {
        book.lock().unwrap().lever[0] = 7;
    }
    let runner = Runner {
        db: &db,
        task: &task,
        account,
        api,
        access: &access,
    };
    let result = runner.prepare_settings("ETH_USDT", to, 8, 10.).await;
    assert_eq!(
        result.is_ok(),
        matches!(case, Scenario::Change | Scenario::Both | Scenario::Ready),
        "{case:?} {venue:?}: {result:?}"
    );
    if matches!(case, Scenario::Lost | Scenario::Stale) {
        assert!(
            runner
                .prepare_settings("ETH_USDT", to, 8, 10.)
                .await
                .is_err()
        );
    }
    let writes = book.lock().unwrap().posts.clone();
    match case {
        Scenario::Change | Scenario::Both => {
            assert_eq!(
                writes.len(),
                2 + usize::from(venue == Venue::Gate) + usize::from(both),
                "{writes:?}"
            );
            runner.api.verify_leverage("ETH_USDT", 8, to).await?;
        }
        Scenario::Stale => assert_eq!(writes.len(), 2),
        Scenario::Lost => assert_eq!(writes.len(), 1),
        _ => assert!(writes.is_empty(), "{case:?} {writes:?}"),
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_dispatch")
            .fetch_one(&db.app)
            .await?,
        0
    );
    db.app.close().await;
    Ok(())
}

#[tokio::test]
async fn flat_verified_accounts_require_exact_contract_approval_and_readback() -> Result<()> {
    for venue in [Venue::Gate, Venue::Bitget, Venue::Okx, Venue::Binance] {
        for case in [
            Scenario::Change,
            Scenario::Both,
            Scenario::Ready,
            Scenario::NoGrant,
            Scenario::Drift,
        ] {
            check(venue, case).await?;
        }
    }
    for case in [
        Scenario::Expired,
        Scenario::Lost,
        Scenario::Stale,
        Scenario::Stops,
    ] {
        check(Venue::Gate, case).await?;
    }
    check(Venue::Binance, Scenario::OverLimit).await
}
