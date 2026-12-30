//! Full startup path with a local signed-request fixture. No exchange hosts
//! or credentials are used. Unexpected paths (including orders) fail the test.
use super::*;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Scenario {
    Change,
    MarginOnly,
    SingleMargin,
    SingleLeverage,
    BadMarginReply,
    LeverageOnly,
    Cross,
    InheritGateCross,
    PartialGateReadback,
    InterruptedGateReads,
    OneLeg,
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
    level_reads: usize,
}
impl Book {
    fn respond(&mut self, req: &reqwest::Request, venue: Venue, case: Scenario) -> Result<Value> {
        let path = req.url().path();
        let query = req.url().query().unwrap_or_default();
        let name = venue.contract("ETH_USDT")?;
        let lev = self.lever;
        let isolated = self.isolated;
        let dual = self.dual;
        let cross = matches!(case, Scenario::Cross | Scenario::InheritGateCross);
        let leg = |i: usize| json!({"contract":name,"mode":if dual {["dual_long","dual_short"][i]}else{"single"},"lever":lev[i].to_string(),"leverage_max":if case==Scenario::OverLimit && i==1{"5"}else{"200"},"pos_margin_mode":if isolated{"isolated"}else{"cross"}});
        let okx = |i: usize| json!({"instId":name,"mgnMode":if cross{"cross"}else{"isolated"},"posSide":if dual&&!cross{["long","short"][i]}else{"net"},"lever":lev[i].to_string()});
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
                "/api/v4/futures/usdt/positions/cross_mode"
                | "/api/v4/futures/usdt/dual_comp/positions/cross_mode" => {
                    assert_eq!(path.contains("/dual_comp/"), dual);
                    assert_eq!(
                        parsed(),
                        json!({"contract":name,"mode":if cross{"CROSS"}else{"ISOLATED"}})
                    );
                    self.isolated = !cross;
                    let row = json!({"contract":name,"pos_margin_mode": if cross{"cross"}else{"isolated"}});
                    if case == Scenario::BadMarginReply {
                        json!([row,{"contract":"WRONG_USDT"}])
                    } else if dual {
                        json!([row, row])
                    } else {
                        row
                    }
                }
                "/api/v4/futures/usdt/dual_comp/positions/ETH_USDT/leverage" => {
                    assert!(dual && self.isolated != cross && bytes.is_empty());
                    assert_eq!(
                        query,
                        if cross {
                            "leverage=0&cross_leverage_limit=8"
                        } else {
                            "leverage=8"
                        }
                    );
                    match case {
                        Scenario::Stale => {}
                        Scenario::PartialGateReadback => self.lever[0] = 8,
                        _ => self.lever = [8, 8],
                    }
                    json!([{"contract":name,"mode":"dual_short"},{"contract":name,"mode":"dual_long"}])
                }
                "/api/v4/futures/usdt/positions/ETH_USDT/set_leverage" => {
                    assert!(!dual && self.isolated && bytes.is_empty());
                    assert_eq!(query, "leverage=8&margin_mode=isolated");
                    self.lever[0] = 8;
                    json!({"contract":name})
                }
                "/api/v3/account/set-leverage" => {
                    let body = parsed();
                    let side = usize::from(body["posSide"] == "short");
                    assert_eq!(body["symbol"], name);
                    assert_eq!(
                        body["marginMode"],
                        if cross { "crossed" } else { "isolated" }
                    );
                    assert_eq!(body["leverage"], "8");
                    self.isolated = !cross;
                    if cross {
                        assert!(body.get("posSide").is_none());
                        self.lever = [8, 8];
                    } else {
                        self.lever[side] = 8;
                    }
                    json!("success")
                }
                "/api/v5/account/set-leverage" => {
                    let body = parsed();
                    let side = usize::from(body["posSide"] == "short");
                    assert_eq!(body["instId"], name);
                    assert_eq!(body["mgnMode"], if cross { "cross" } else { "isolated" });
                    if cross {
                        assert!(body.get("posSide").is_none());
                    }
                    assert_eq!(body["lever"], "8");
                    self.lever[side] = 8;
                    json!([body])
                }
                "/fapi/v1/marginType" => {
                    assert!(std::str::from_utf8(bytes)?.starts_with(if cross {
                        "marginType=CROSSED&symbol=ETHUSDT&"
                    } else {
                        "marginType=ISOLATED&symbol=ETHUSDT&"
                    }));
                    self.isolated = !cross;
                    json!({"code":200})
                }
                "/fapi/v1/leverage" => {
                    assert!(
                        self.isolated != cross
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
                    self.level_reads += 1;
                    // Review, runner comparison, pre-write check, readback.
                    if case == Scenario::InterruptedGateReads && matches!(self.level_reads, 3 | 5) {
                        return Err(crate::exchange::private::ReadUnavailable(0).into());
                    }
                    json!([leg(1), leg(0)])
                }
                "/api/v3/account/settings" => {
                    json!({"uid":421,"holdMode":if dual{"hedge_mode"}else{"one_way_mode"},"symbolConfigList":[{"symbol":name,"category":"USDT-FUTURES","marginMode":if isolated{"isolated"}else{"crossed"},"leverage":if dual{json!(lev)}else{json!(lev[0])}}]})
                }
                "/api/v5/account/leverage-info" => {
                    assert!(query.contains(if cross {
                        "mgnMode=cross"
                    } else {
                        "mgnMode=isolated"
                    }));
                    if dual && !cross {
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
    if case == Scenario::InheritGateCross {
        api.use_margin(&json!({}))?;
    } else {
        api.use_margin(
            &json!({"margin_mode":if case==Scenario::Cross{"crossed"}else{"isolated"}}),
        )?;
    }
    let both = case == Scenario::Both;
    let dual = !matches!(case, Scenario::SingleMargin | Scenario::SingleLeverage);
    let book = Arc::new(Mutex::new(Book {
        dual: dual && !both,
        isolated: !matches!(
            case,
            Scenario::Change
                | Scenario::Both
                | Scenario::MarginOnly
                | Scenario::SingleMargin
                | Scenario::BadMarginReply
                | Scenario::InheritGateCross
        ),
        lever: match case {
            Scenario::Ready | Scenario::MarginOnly | Scenario::SingleMargin => [8, 8],
            Scenario::OneLeg => [8, 5],
            _ => [3, 5],
        },
        posts: vec![],
        level_reads: 0,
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
    let to = PositionMode::required(dual);
    if both {
        sqlx::query(
            "INSERT INTO desk_mode_switches(task_id,from_mode,to_mode) VALUES('t','single','dual')",
        )
        .execute(&db.app)
        .await?;
    }
    if !matches!(case, Scenario::NoGrant | Scenario::OverLimit) {
        let proposal = api
            .adjustment(
                "a",
                "ETH_USDT",
                PositionMode::required(dual && !both),
                to,
                8,
            )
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
        api: std::sync::Arc::new(api),
        access: &access,
    };
    assert!(task.preparing(&db, "warming").await?);
    assert!(task.preparing(&db, "aligning").await?);
    assert!(!task.feed(&db, Some("streaming")).await?);
    assert!(!task.activate(&db, Some("streaming")).await?);
    let phase = || {
        sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT state,feed_state FROM desk_tasks WHERE id='t'",
        )
        .fetch_one(&db.app)
    };
    assert_eq!(phase().await?, ("starting".into(), Some("aligning".into())));
    let result = runner.prepare_settings("ETH_USDT", to, 8, 10.).await;
    assert_eq!(
        result.is_ok(),
        matches!(
            case,
            Scenario::Change
                | Scenario::Both
                | Scenario::Ready
                | Scenario::InterruptedGateReads
                | Scenario::Cross
                | Scenario::InheritGateCross
                | Scenario::SingleMargin
                | Scenario::SingleLeverage
                | Scenario::OneLeg
                | Scenario::LeverageOnly
                | Scenario::MarginOnly
        ),
        "{case:?} {venue:?}: {result:?}"
    );
    if matches!(
        case,
        Scenario::Lost | Scenario::Stale | Scenario::PartialGateReadback
    ) {
        assert!(
            runner
                .prepare_settings("ETH_USDT", to, 8, 10.)
                .await
                .is_err()
        );
    }
    if let Err(error) = result {
        assert!(!task.activate(&db, Some("streaming")).await?);
        if case == Scenario::Expired {
            assert!(error.to_string().contains("180 秒"));
        }
        if case == Scenario::OverLimit && venue == Venue::Gate {
            assert!(error.to_string().contains("上限为 5 倍"));
        }
    } else {
        assert_eq!(phase().await?, ("starting".into(), Some("verified".into())));
        // Waiting for a later candle requires a fresh readback, never
        // another write or a new approval.
        assert!(task.preparing(&db, "aligning").await?);
        assert!(!task.activate(&db, Some("streaming")).await?);
        if case == Scenario::Ready && venue == Venue::Gate {
            book.lock().unwrap().lever[0] = 7;
            assert!(
                runner
                    .verify_settings("ETH_USDT", to, 8, 10.)
                    .await
                    .is_err()
            );
            assert!(!task.activate(&db, Some("streaming")).await?);
            book.lock().unwrap().lever[0] = 8;
        }
        runner.verify_settings("ETH_USDT", to, 8, 10.).await?;
        let mut stale = task.clone();
        stale.generation += 1;
        assert!(!stale.activate(&db, Some("streaming")).await?);
        assert!(task.activate(&db, Some("streaming")).await?);
        assert_eq!(phase().await?, ("running".into(), Some("streaming".into())));
        assert!(!task.activate(&db, Some("streaming")).await?);
        assert!(!task.preparing(&db, "checking").await?);
        assert!(task.feed(&db, Some("idle")).await?);
    }
    let writes = book.lock().unwrap().posts.clone();
    match case {
        Scenario::Change | Scenario::Both => {
            assert_eq!(writes.len(), 2 + usize::from(both), "{writes:?}");
            runner.api.verify_leverage("ETH_USDT", 8, to).await?;
        }
        Scenario::LeverageOnly => {
            assert_eq!(
                writes.len(),
                if matches!(venue, Venue::Binance | Venue::Gate) {
                    1
                } else {
                    2
                }
            )
        }
        Scenario::OneLeg
        | Scenario::BadMarginReply
        | Scenario::SingleMargin
        | Scenario::SingleLeverage => {
            assert_eq!(writes.len(), 1)
        }
        Scenario::MarginOnly => {
            assert_eq!(writes.len(), if venue == Venue::Bitget { 2 } else { 1 })
        }
        Scenario::Cross => assert_eq!(
            writes.len(),
            match venue {
                Venue::Gate | Venue::Binance => 2,
                Venue::Bitget | Venue::Okx => 1,
            }
        ),
        Scenario::Stale
        | Scenario::PartialGateReadback
        | Scenario::InheritGateCross
        | Scenario::InterruptedGateReads => {
            if case == Scenario::InterruptedGateReads {
                assert!(book.lock().unwrap().level_reads >= 7);
            }
            assert_eq!(
                writes,
                ["/api/v4/futures/usdt/dual_comp/positions/ETH_USDT/leverage"]
            )
        }
        Scenario::Lost => assert_eq!(writes.len(), 1),
        _ => assert!(writes.is_empty(), "{case:?} {writes:?}"),
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_dispatch")
            .fetch_one(&db.app)
            .await?,
        0
    );
    if case == Scenario::PartialGateReadback {
        sqlx::query("UPDATE desk_tasks SET state='failed' WHERE id='t'")
            .execute(&db.app)
            .await?;
        let mut failed = task.clone();
        failed.state = "failed".to_owned();
        let review = failed
            .settings_review(&db, "desk")
            .await
            .expect("review should be available");
        assert_eq!(review["target_margin"], "isolated");
        assert_eq!(review["mode_target"], "dual");
        assert_eq!(review["target_leverage"], 8);
        assert_eq!(review["levels_before"][0]["leverage"], 3.);
        assert_eq!(review["levels_before"][1]["leverage"], 5.);
        assert!(review.get("account_id").is_none());
        assert!(failed.settings_review(&db, "other").await.is_none());
        failed.generation += 1;
        assert!(failed.settings_review(&db, "desk").await.is_none());
    }
    db.app.close().await;
    Ok(())
}

#[tokio::test]
async fn flat_verified_accounts_require_exact_contract_approval_and_readback() -> Result<()> {
    for venue in [Venue::Gate, Venue::Bitget, Venue::Okx, Venue::Binance] {
        for case in [
            Scenario::Change,
            Scenario::Both,
            Scenario::LeverageOnly,
            Scenario::Cross,
            Scenario::Ready,
            Scenario::NoGrant,
            Scenario::Drift,
        ] {
            check(venue, case).await?;
        }
    }
    // OKX scopes leverage per requested margin mode, with no separate toggle.
    for venue in [Venue::Gate, Venue::Bitget, Venue::Binance] {
        check(venue, Scenario::MarginOnly).await?;
    }
    for venue in [Venue::Gate, Venue::Okx] {
        check(venue, Scenario::OneLeg).await?;
    }
    for case in [
        Scenario::SingleMargin,
        Scenario::SingleLeverage,
        Scenario::InheritGateCross,
        Scenario::OverLimit,
        Scenario::PartialGateReadback,
        Scenario::InterruptedGateReads,
        Scenario::BadMarginReply,
        Scenario::Expired,
        Scenario::Lost,
        Scenario::Stale,
        Scenario::Stops,
    ] {
        check(Venue::Gate, case).await?;
    }
    check(Venue::Binance, Scenario::OverLimit).await
}
