//! No exchange connections. Only construct requests and parse fixture replies.
use super::{Client, Credentials, MarginMode, PositionMode, Request, Venue, receipts};
use crate::{
    domain::{Instrument, Side},
    engine::{Action, Order, Reason},
};
use anyhow::Result;
use serde_json::json;

const VENUES: [Venue; 4] = [Venue::Gate, Venue::Bitget, Venue::Okx, Venue::Binance];
fn fixture(venue: Venue) -> (Instrument, Order) {
    let i = Instrument {
        exchange: venue.id().to_string(),
        symbol: "ETH_USDT".into(),
        tick_size: 0.01,
        lot_size: 0.001,
        contract_size: 1.,
    };
    let order = Order {
        id: 1,
        signal_at: 100,
        visible_at: 100,
        action: Action::Open,
        side: Side::Long,
        reason: Reason::Signal,
        lots: 5,
        filled: 0,
        budget_lots: 5,
        stop_pct: Some(2.),
        take_pct: None,
        part: None,
        intent: None,
    };
    (i, order)
}
fn client(venue: Venue) -> Result<Client> {
    Client::new(
        venue,
        "demo",
        Credentials {
            key: "fixture-key".into(),
            secret: "synthetic-secret".into(),
            passphrase: if venue.needs_passphrase() {
                "test-pass".into()
            } else {
                String::new()
            },
        },
    )
}

#[test]
fn mainnet_gate_reads_use_the_signed_query_and_json_headers() -> Result<()> {
    let mut c = client(Venue::Gate)?;
    c.demo = false;
    let req = c.signed(
        "/api/v4/futures/usdt/positions",
        "holding=true&limit=100",
        None,
        1_780_000_000_500,
        false,
    )?;
    assert_eq!(
        req.url().as_str(),
        "https://api.gateio.ws/api/v4/futures/usdt/positions?holding=true&limit=100"
    );
    assert_eq!(req.method(), reqwest::Method::GET);
    let h = req.headers();
    assert_eq!(h["Accept"], "application/json");
    assert_eq!(h["Content-Type"], "application/json");
    assert_eq!(h["Timestamp"], "1780000000");
    assert!(h["KEY"].is_sensitive() && h["SIGN"].is_sensitive());
    // Fixed fixture computed independently with Python hmac.digest, including
    // the transmitted query string, the empty body hash and seconds timestamp.
    assert_eq!(
        h["SIGN"].to_str()?,
        concat!(
            "f75f7f0ec89c0026dfbda6e20cd29dca711652c18fa8a60ada1225ee514d7949",
            "195a21c3a50361a616952e48d4c0b9063cb64d1546234cf11b33c241d7e130ce",
        )
    );
    assert!(req.body().is_none());
    Ok(())
}

#[tokio::test]
async fn gate_errors_are_bounded_allowlisted_and_never_include_server_text() -> Result<()> {
    use super::gate::RequestInfo;
    use axum::http::Response;
    let c = client(Venue::Gate)?;
    let failure = async |status: u16, body: String, demo: bool| {
        let info = RequestInfo::new("/api/v4/futures/usdt/accounts", demo);
        let response = Response::builder().status(status).body(body).unwrap();
        let error = c.decode(Some(info), response.into()).await.unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(&format!("HTTP {status}")));
        assert!(text.contains(if demo { "模拟盘" } else { "主网" }));
        assert!(text.contains("USDT 永续账户"));
        for forbidden in [
            "private-value",
            "192.0.2.1",
            "fixture-key",
            "synthetic-secret",
        ] {
            assert!(!text.contains(forbidden));
        }
        text
    };
    for (label, detail) in [
        ("IP_FORBIDDEN", "白名单"),
        ("FORBIDDEN", "读取权限"),
        ("READ_ONLY", "只读"),
        ("INVALID_KEY", "有效"),
        ("INVALID_SIGNATURE", "签名"),
        ("INVALID_CREDENTIALS", "模拟盘"),
        ("REQUEST_EXPIRED", "时间戳"),
        ("ACCOUNT_LOCKED", "锁定"),
        ("MISSING_REQUIRED_HEADER", "认证请求头"),
    ] {
        let reply =
            json!({"label":label,"message":"192.0.2.1 private-value synthetic-secret"}).to_string();
        let text = failure(403, reply, false).await;
        assert!(text.contains(label) && text.contains(detail));
    }
    let legacy =
        json!({"label":"FORBIDDEN","message":"Request IP not in whitelist: 192.0.2.1"}).to_string();
    assert!(failure(403, legacy, true).await.contains("不在"));
    for body in [
        "<html>private-value</html>".to_string(),
        String::new(),
        "private-value".repeat(1600),
    ] {
        assert!(failure(403, body, false).await.contains("网络出口"));
    }
    let hostile = json!({"label":"private-value","message":"fixture-key"}).to_string();
    assert!(failure(403, hostile, false).await.contains("读取权限"));
    assert!(
        failure(200, json!({"label":"REQUEST_EXPIRED"}).to_string(), false)
            .await
            .contains("REQUEST_EXPIRED")
    );
    let ok = Response::builder()
        .status(200)
        .body(r#"{"currency":"USDT"}"#)?;
    let value = c
        .decode(
            Some(RequestInfo::new("/api/v4/futures/usdt/accounts", false)),
            ok.into(),
        )
        .await?;
    assert_eq!(value["currency"], "USDT");
    Ok(())
}

#[test]
fn demo_hosts_signed_headers_and_order_scopes_are_separate() -> Result<()> {
    for v in VENUES {
        let c = client(v)?;
        let (i, mut o) = fixture(v);
        let req = Request::order(
            &i,
            PositionMode::Single,
            MarginMode::Isolated,
            &o,
            "qxfixture",
            2000.10,
        )?;
        let built = c.signed(req.path, "", Some(&req.body), 1_780_000_000_000, false)?;
        assert_eq!(built.method(), reqwest::Method::POST);
        assert!(!built.url().as_str().contains("synthetic-secret"));
        let headers = built.headers();
        let b = &req.body;
        match v {
            Venue::Gate => {
                assert_eq!(built.url().host_str(), Some("api-testnet.gateapi.io"));
                assert!(headers["SIGN"].is_sensitive() && headers["KEY"].is_sensitive());
                assert_eq!(b["size"], "0.005");
                assert_eq!(b["tif"], "ioc");
                assert_eq!(b["price"], "2000.1");
            }
            Venue::Bitget => {
                assert_eq!(headers["paptrading"], "1");
                assert!(headers["ACCESS-PASSPHRASE"].is_sensitive());
                assert_eq!(b["timeInForce"], "ioc");
                assert_eq!(b["side"], "buy");
            }
            Venue::Okx => {
                assert_eq!(headers["x-simulated-trading"], "1");
                assert!(headers["OK-ACCESS-SIGN"].is_sensitive());
                assert_eq!(b["ordType"], "ioc");
                assert_eq!(b["instId"], "ETH-USDT-SWAP");
            }
            Venue::Binance => {
                assert_eq!(built.url().host_str(), Some("demo-fapi.binance.com"));
                assert!(headers["X-MBX-APIKEY"].is_sensitive());
                let body = std::str::from_utf8(built.body().unwrap().as_bytes().unwrap())?;
                assert!(body.contains("timeInForce=IOC") && body.contains("&signature="));
            }
        }
        assert!(
            req.ack(v, &json!({"id":"1","symbol":"wrong","sCode":"0"}))
                .is_err()
        );
        let guard = Request::protection(
            &i,
            PositionMode::Single,
            MarginMode::Isolated,
            o.side,
            "safety",
            1960.,
            o.lots,
        )?;
        assert!(guard.protection);
        assert!(guard.path != req.path);
        o.stop_pct = None;
        assert!(
            Request::order(
                &i,
                PositionMode::Single,
                MarginMode::Isolated,
                &o,
                "other",
                2000.10
            )
            .is_err()
        );
        o.action = Action::Close;
        let exit = Request::order(
            &i,
            PositionMode::Single,
            MarginMode::Isolated,
            &o,
            "exit",
            1990.,
        )?;
        let b = exit.body;
        assert!(
            b["reduce_only"] == true
                || b["reduceOnly"] == true
                || b["reduceOnly"] == "yes"
                || b["reduceOnly"] == "true"
        );
        if v != Venue::Gate {
            assert_eq!(b["side"].as_str().unwrap().to_ascii_lowercase(), "sell");
        }
    }
    Ok(())
}

#[test]
fn fills_must_match_contract_fees_side_quantity_and_time() -> Result<()> {
    for v in VENUES {
        let (mut i, mut o) = fixture(v);
        let raw = fill_reply(v);
        let result = receipts::parse(&i, PositionMode::Single, &o, "42", &raw, 102)?;
        let r = &result[0].receipt;
        assert_eq!((r.at, r.visible_at, r.lots, r.fee), (101, 102, 5, 0.01));
        assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &raw, 99).is_err());
        assert!(receipts::parse(&i, PositionMode::Single, &o, "43", &raw, 102).is_err());
        let mut duplicated = raw.clone();
        let rows = if v == Venue::Bitget {
            &mut duplicated["list"]
        } else {
            &mut duplicated
        }
        .as_array_mut()
        .unwrap();
        rows.push(rows[0].clone());
        o.lots = 10;
        assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &duplicated, 102).is_err());
        o.side = Side::Short;
        assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &raw, 102).is_err());
        o.side = Side::Long;
        o.lots = 4;
        assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &raw, 102).is_err());
        o.lots = 5;
        if v != Venue::Gate {
            let mut wrong = raw.clone();
            match v {
                Venue::Okx => wrong[0]["feeCcy"] = json!("EUR"),
                Venue::Binance => wrong[0]["commissionAsset"] = json!("BNB"),
                _ => wrong["list"][0]["feeDetail"][0]["feeCoin"] = json!("BGB"),
            }
            assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &wrong, 102).is_err());
        }
        i.symbol = "BTC_USDT".into();
        assert!(receipts::parse(&i, PositionMode::Single, &o, "42", &raw, 102).is_err());
    }
    Ok(())
}

fn fill_reply(v: Venue) -> serde_json::Value {
    match v {
        Venue::Gate => {
            json!([{"contract":"ETH_USDT","order_id":"42","id":"1","size":"0.005","price":"2000.10","fee":"0.01","create_time":"101"}])
        }
        Venue::Bitget => {
            json!({"list":[{"category":"USDT-FUTURES","symbol":"ETHUSDT","orderId":"42","execId":"1","side":"buy","execPrice":"2000.1","execQty":"0.005","feeDetail":[{"feeCoin":"USDT","fee":"0.01"}],"createdTime":"101000"}]})
        }
        Venue::Okx => {
            json!([{"instId":"ETH-USDT-SWAP","ordId":"42","billId":"1","side":"buy","posSide":"net","feeCcy":"USDT","fee":"-0.01","fillPx":"2000.1","fillSz":"0.005","fillTime":"101000"}])
        }
        Venue::Binance => {
            json!([{"symbol":"ETHUSDT","orderId":42,"id":1,"side":"BUY","positionSide":"BOTH","commissionAsset":"USDT","commission":"0.01","price":"2000.10","qty":"0.005","time":101000}])
        }
    }
}

#[test]
fn hedge_orders_and_fills_are_bound_to_the_correct_leg() -> Result<()> {
    let mode = PositionMode::Dual;
    for venue in VENUES {
        let (i, mut o) = fixture(venue);
        for (side, leg, close) in [
            (Side::Long, "long", "close_long"),
            (Side::Short, "short", "close_short"),
        ] {
            o.side = side;
            let stop = Request::protection(&i, mode, MarginMode::Isolated, side, "stop", 1960., 5)?;
            let exit = if side == Side::Long { "sell" } else { "buy" };
            let b = &stop.body;
            assert!(b.get("reduceOnly").is_none());
            match venue {
                Venue::Gate => {
                    assert_eq!(b["initial"]["auto_size"], close);
                    assert_eq!(b["initial"]["reduce_only"], true);
                    assert_eq!(b["initial"]["size"], 0);
                    assert!(b["initial"].get("close").is_none());
                }
                Venue::Bitget | Venue::Okx => {
                    assert_eq!(b["posSide"], leg);
                    assert_eq!(b["side"], exit);
                    if venue == Venue::Okx {
                        assert_eq!(b["sz"], "0.005");
                        assert!(b.get("closeFraction").is_none());
                    } else {
                        assert_eq!(b["tpslMode"], "full");
                    }
                }
                Venue::Binance => {
                    assert_eq!(b["positionSide"], leg.to_uppercase());
                    assert_eq!(b["side"], exit.to_uppercase());
                    assert_eq!(b["closePosition"], "true");
                    assert!(b.get("quantity").is_none());
                }
            }
            for action in [Action::Open, Action::Add, Action::Reduce, Action::Close] {
                o.action = action;
                let opening = action.increase();
                let buy = (side == Side::Long) == opening;
                let trade = if buy { "buy" } else { "sell" };
                let signed = if buy { "0.005" } else { "-0.005" };
                let req = Request::order(&i, mode, MarginMode::Isolated, &o, "order", 2000.)?;
                let b = &req.body;
                assert!(b.get("reduceOnly").is_none());
                let mut raw = fill_reply(venue);
                match venue {
                    Venue::Gate => {
                        assert_eq!(b["reduce_only"], !opening);
                        if action == Action::Close {
                            assert_eq!(b["auto_size"], close);
                            assert_eq!(b["size"], 0);
                        } else {
                            assert_eq!(b["size"], signed);
                            assert!(b.get("auto_size").is_none());
                        }
                        raw[0]["size"] = json!(signed);
                        raw[0]["close_size"] = json!(if opening { "0" } else { signed });
                    }
                    Venue::Bitget | Venue::Okx => {
                        assert_eq!(b["posSide"], leg);
                        assert_eq!(b["side"], trade);
                        if venue == Venue::Okx {
                            raw[0]["side"] = json!(trade);
                            raw[0]["posSide"] = json!(leg);
                        } else {
                            raw["list"][0]["side"] = json!(trade);
                            raw["list"][0]["tradeSide"] =
                                json!(if opening { "open" } else { "close" });
                        }
                    }
                    Venue::Binance => {
                        assert_eq!(b["positionSide"], leg.to_uppercase());
                        assert_eq!(b["side"], trade.to_uppercase());
                        raw[0]["side"] = json!(trade.to_uppercase());
                        raw[0]["positionSide"] = json!(leg.to_uppercase());
                    }
                }
                let parse =
                    |data: &serde_json::Value| receipts::parse(&i, mode, &o, "42", data, 102);
                assert_eq!(parse(&raw)?[0].receipt.lots, 5);
                match venue {
                    Venue::Gate => raw[0]["close_size"] = json!(if opening { signed } else { "0" }),
                    Venue::Okx => {
                        raw[0]["posSide"] = json!(if leg == "long" { "short" } else { "long" })
                    }
                    Venue::Bitget => {
                        raw["list"][0]["tradeSide"] = json!(if opening { "close" } else { "open" })
                    }
                    Venue::Binance => raw[0]["positionSide"] = json!("BOTH"),
                }
                assert!(parse(&raw).is_err());
            }
        }
    }
    Ok(())
}

#[test]
fn okx_hedge_resize_checks_both_request_and_existing_stop_ids() -> Result<()> {
    let (i, _) = fixture(Venue::Okx);
    let resize = Request::resize_okx(&i, "42", "resize", 8, 1980.)?;
    assert_eq!(resize.body["newSz"], "0.008");
    assert_eq!(resize.body["cxlOnFail"], false);
    for (id, tag, ok) in [
        ("42", "resize", true),
        ("43", "resize", false),
        ("42", "other", false),
    ] {
        let res = json!([{"algoId":id,"reqId":tag,"sCode":"0"}]);
        assert_eq!(resize.ack(Venue::Okx, &res).is_ok(), ok);
    }
    Ok(())
}

#[test]
fn bitget_entry_exit_and_protection_use_the_same_frozen_margin() -> Result<()> {
    let (i, o) = fixture(Venue::Bitget);
    for position in [PositionMode::Single, PositionMode::Dual] {
        for margin in [MarginMode::Crossed, MarginMode::Isolated] {
            for side in [Side::Long, Side::Short] {
                let mut order = o.clone();
                order.side = side;
                let entry = Request::order(&i, position, margin, &order, "entry", 2000.)?;
                let stop =
                    Request::protection(&i, position, margin, side, "stop", 1900., order.lots)?;
                order.action = Action::Close;
                let exit = Request::order(&i, position, margin, &order, "exit", 1980.)?;
                for req in [entry, stop, exit] {
                    assert_eq!(req.body["marginMode"], margin.code());
                    if position == PositionMode::Dual {
                        assert_eq!(req.body["posSide"], position.pos_side(side));
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn bitget_settings_require_a_live_task_even_before_reading() -> Result<()> {
    let mut c = client(Venue::Bitget)?;
    c.demo = false;
    let error = c
        .configure_bitget("ETH_USDT", 5, PositionMode::Dual, || async {
            panic!("unarmed clients must fail before an update");
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("执行授权"));
    Ok(())
}

#[test]
fn net_target_is_a_reduce_only_limit_on_both_sides() -> Result<()> {
    for venue in VENUES {
        let (i, mut order) = fixture(venue);
        for mode in [PositionMode::Single, PositionMode::Dual] {
            let dual = mode == PositionMode::Dual;
            let make = |o: &Order, price| {
                Request::net_exit(&i, mode, MarginMode::Isolated, o, "net", price)
            };
            order.action = Action::Open;
            assert!(make(&order, 100.).is_err());
            order.action = Action::Close;
            order.reason = Reason::NetTarget;
            for (side, level, leg, action) in [
                (Side::Long, "100.02", "long", "sell"),
                (Side::Short, "100.01", "short", "buy"),
            ] {
                order.side = side;
                let req = make(&order, 100.013)?;
                assert!(!req.protection);
                let b = req.body;
                assert_eq!(b[if venue == Venue::Okx { "px" } else { "price" }], level);
                if venue != Venue::Gate {
                    assert_eq!(b["side"].as_str().unwrap().to_ascii_lowercase(), action);
                    assert_eq!(b.get("reduceOnly").is_none(), dual);
                }
                match venue {
                    Venue::Gate => {
                        assert_eq!(b["reduce_only"], true);
                        assert_eq!(b["tif"], "ioc");
                        if dual {
                            assert_eq!(b["size"], 0);
                            assert_eq!(b["auto_size"], format!("close_{leg}"));
                        } else {
                            assert_eq!(
                                b["size"],
                                if side == Side::Long {
                                    "-0.005"
                                } else {
                                    "0.005"
                                }
                            );
                        }
                    }
                    Venue::Bitget => {
                        assert_eq!(b["timeInForce"], "ioc");
                        assert_eq!(b["orderType"], "limit");
                        assert_eq!(b["qty"], "0.005");
                        if dual {
                            assert_eq!(b["posSide"], leg);
                        } else {
                            assert_eq!(b["reduceOnly"], "yes");
                        }
                    }
                    Venue::Okx => {
                        assert_eq!(b["ordType"], "ioc");
                        assert_eq!(b["sz"], "0.005");
                        assert_eq!(b["posSide"], if dual { leg } else { "net" });
                        if !dual {
                            assert_eq!(b["reduceOnly"], true);
                        }
                    }
                    Venue::Binance => {
                        assert_eq!(b["type"], "LIMIT");
                        assert_eq!(b["timeInForce"], "IOC");
                        assert_eq!(b["quantity"], "0.005");
                        assert_eq!(
                            b["positionSide"],
                            if dual {
                                leg.to_uppercase()
                            } else {
                                "BOTH".into()
                            }
                        );
                        if !dual {
                            assert_eq!(b["reduceOnly"], "true");
                        }
                    }
                }
                for price in [0., -1., f64::NAN] {
                    assert!(make(&order, price).is_err())
                }
            }
        }
    }
    Ok(())
}

mod layered;
