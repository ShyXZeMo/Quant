//! Exercise signed request construction, decoded receipts and the durable
//! one-use grant with synthetic clients. No requests leave the process.
mod contract;
use super::{PositionMode, Runner};
use crate::{
    exchange::{credentials::Credentials, private::Client, venue::Venue},
    storage::Store,
    workspace::Access,
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Switch,
    Matches,
    NoConsent,
    Expired,
    Stopped,
    WrongRevision,
    Occupied,
    OtherBook,
    Failed,
    MissingReceipt,
    StaleRead,
    ChangedIdentity,
    LateOrder,
}

fn reply(
    req: &reqwest::Request,
    venue: Venue,
    dual: bool,
    case: Case,
    calls: &AtomicUsize,
) -> Result<Value> {
    let path = req.url().path();
    let query = req.url().query().unwrap_or_default();
    let sent = calls.load(SeqCst) != 0;
    let switched = case == Case::Matches || (sent && case != Case::StaleRead);
    let actual = if switched { dual } else { !dual };
    let user = if sent && case == Case::ChangedIdentity {
        422
    } else {
        421
    };
    let data = if req.method() == "POST" {
        assert_eq!(calls.fetch_add(1, SeqCst), 0);
        let bytes = req.body().unwrap().as_bytes().unwrap();
        let ok = match venue {
            Venue::Gate => {
                assert_eq!(path, "/api/v4/futures/usdt/set_position_mode");
                assert_eq!(
                    query,
                    if dual {
                        "position_mode=dual"
                    } else {
                        "position_mode=single"
                    }
                );
                assert!(bytes.is_empty());
                json!({"currency":"USDT","in_dual_mode":dual})
            }
            Venue::Bitget => {
                assert_eq!(path, "/api/v3/account/set-hold-mode");
                assert_eq!(
                    serde_json::from_slice::<Value>(bytes)?,
                    json!({"holdMode":if dual {"hedge_mode"}else{"one_way_mode"}})
                );
                json!("success")
            }
            Venue::Okx => {
                assert_eq!(path, "/api/v5/account/set-position-mode");
                let row = json!({"posMode":if dual {"long_short_mode"}else{"net_mode"}});
                assert_eq!(serde_json::from_slice::<Value>(bytes)?, row);
                json!([row])
            }
            Venue::Binance => {
                assert_eq!(path, "/fapi/v1/positionSide/dual");
                assert!(
                    std::str::from_utf8(bytes)?
                        .starts_with(&format!("dualSidePosition={dual}&recvWindow="))
                );
                json!({"code":200,"msg":"success"})
            }
        };
        match case {
            Case::MissingReceipt => bail!("测试回执丢失"),
            Case::Failed => json!({"code":-4067,"msg":"rejected"}),
            _ => ok,
        }
    } else {
        assert_eq!(req.method(), "GET");
        match path {
            "/api/v4/futures/usdt/accounts" => {
                json!({"user":user,"currency":"USDT","unrealised_pnl":"0","total":"50","available":"50","margin_mode":0,"in_dual_mode":actual})
            }
            "/api/v3/account/settings" => {
                json!({"uid":user,"holdMode":if actual{"hedge_mode"}else{"one_way_mode"}})
            }
            "/api/v3/account/assets" => {
                json!({"positionValue":"0","assets":[{"coin":"USDT","equity":"50","available":"50","debt":"0"}]})
            }
            "/api/v3/position/current-position" => json!({"list":null}),
            "/api/v3/trade/unfilled-orders" => json!({"list":[]}),
            "/api/v3/trade/unfilled-strategy-orders"
                if case == Case::OtherBook && query == "category=COIN-FUTURES" =>
            {
                json!([{}])
            }
            "/api/v5/account/config" => {
                json!([{"uid":user,"acctLv":"2","posMode":if actual{"long_short_mode"}else{"net_mode"}}])
            }
            "/api/v5/account/balance" => {
                json!([{"details":[{"ccy":"USDT","availEq":"50","eq":"50","upl":"0"}]}])
            }
            "/api/v5/account/positions"
                if case == Case::OtherBook && query == "instType=FUTURES" =>
            {
                json!([{"pos":"1"}])
            }
            "/fapi/v3/account" => {
                json!({"assets":[{"asset":"USDT","walletBalance":50,"availableBalance":50,"unrealizedProfit":0}]})
            }
            "/fapi/v1/accountConfig" => {
                json!({"canTrade":true,"multiAssetsMargin":false,"dualSidePosition":actual})
            }
            "/fapi/v3/balance" => json!([{"asset":"USDT","accountAlias":user}]),
            "/api/v4/futures/usdt/price_orders"
                if case == Case::Occupied || (sent && case == Case::LateOrder) =>
            {
                json!([{}])
            }
            "/api/v4/futures/usdt/orders"
            | "/api/v4/futures/usdt/price_orders"
            | "/api/v4/futures/usdt/positions"
            | "/api/v5/account/positions"
            | "/api/v5/trade/orders-pending"
            | "/api/v5/trade/orders-algo-pending"
            | "/fapi/v3/positionRisk"
            | "/fapi/v1/openOrders"
            | "/fapi/v1/openAlgoOrders"
            | "/api/v3/trade/unfilled-strategy-orders" => json!([]),
            other => panic!("unexpected fixture endpoint {other}"),
        }
    };
    Ok(match venue {
        Venue::Bitget => json!({"code":"00000","data":data}),
        Venue::Okx => json!({"code":"0","data":data}),
        _ => data,
    })
}

async fn exercise(venue: Venue, dual: bool, case: Case) -> Result<()> {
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
    let writes = Arc::new(AtomicUsize::new(0));
    let calls = writes.clone();
    api.fixture = Some(Box::new(move |req| reply(req, venue, dual, case, &calls)));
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
    if case != Case::NoConsent {
        sqlx::query("INSERT INTO desk_mode_switches(task_id,from_mode,to_mode) VALUES('t',?,?)")
            .bind(PositionMode::required(!dual).name())
            .bind(to.name())
            .execute(&db.app)
            .await?;
    }
    let invalidate = match case {
        Case::Expired => Some("UPDATE desk_mode_switches SET created=unixepoch()-181"),
        Case::Stopped => Some("UPDATE desk_tasks SET generation=2,state='stopped'"),
        Case::WrongRevision => Some("UPDATE desk_live_reviews SET revision=2"),
        _ => None,
    };
    if let Some(sql) = invalidate {
        sqlx::query(sql).execute(&db.app).await?;
    }
    let runner = Runner {
        db: &db,
        task: &task,
        account,
        api: std::sync::Arc::new(api),
        access: &access,
    };
    let result = runner
        .prepare_mode(
            if case == Case::Matches {
                to
            } else {
                PositionMode::required(!dual)
            },
            to,
            10.,
        )
        .await;
    assert_eq!(
        result.is_ok(),
        matches!(case, Case::Switch | Case::Matches),
        "{venue:?} {case:?} {dual} {result:?}"
    );
    let sent = matches!(
        case,
        Case::Switch
            | Case::Failed
            | Case::MissingReceipt
            | Case::StaleRead
            | Case::ChangedIdentity
            | Case::LateOrder
    );
    if case == Case::StaleRead {
        // Lost/stale read-back cannot reuse the grant.
        assert!(
            runner
                .prepare_mode(
                    if case == Case::Matches {
                        to
                    } else {
                        PositionMode::required(!dual)
                    },
                    to,
                    10.
                )
                .await
                .is_err()
        );
    }
    assert_eq!(writes.load(SeqCst), usize::from(sent), "{case:?}");
    assert_eq!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM desk_mode_switches WHERE consumed IS NOT NULL)"
        )
        .fetch_one(&db.app)
        .await?,
        sent
    );
    let saved: Option<String> = sqlx::query_scalar(
        "SELECT json_extract(snapshot,'$.mode') FROM desk_accounts WHERE id='a'",
    )
    .fetch_one(&db.app)
    .await?;
    if result.is_ok() {
        assert_eq!(saved.as_deref(), Some(to.name()));
    }
    if case == Case::ChangedIdentity {
        assert!(saved.is_none());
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
async fn both_switch_directions_require_receipts_and_independent_reads() -> Result<()> {
    for venue in [Venue::Gate, Venue::Bitget, Venue::Binance, Venue::Okx] {
        for dual in [true, false] {
            exercise(venue, dual, Case::Switch).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn unchanged_unapproved_busy_or_uncertain_accounts_do_not_trade_or_retry() -> Result<()> {
    for case in [
        Case::Matches,
        Case::NoConsent,
        Case::Expired,
        Case::Stopped,
        Case::WrongRevision,
        Case::Occupied,
        Case::Failed,
        Case::MissingReceipt,
        Case::StaleRead,
        Case::ChangedIdentity,
        Case::LateOrder,
    ] {
        exercise(Venue::Gate, true, case).await?;
    }
    for venue in [Venue::Bitget, Venue::Okx] {
        exercise(venue, false, Case::OtherBook).await?;
    }
    Ok(())
}
