//! Synthetic venue frames and signed GET fixtures only.
use super::*;
use crate::{exchange::credentials::Credentials, market::funding::Notice};
use serde_json::json;

const AT: i64 = 1704067200;
const MS: i64 = AT * 1000 + 451;
fn api(venue: Venue) -> Result<Client> {
    let api = Client::new(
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
    )?;
    api.gate_user.set(123456).unwrap();
    Ok(api)
}
fn billing(v: Venue) -> Result<Billing> {
    Billing::new(Arc::new(api(v)?), v, "ETH_USDT", "demo")
}

#[tokio::test]
async fn signed_reads_are_scoped_and_deduplicated_on_every_venue() -> Result<()> {
    for venue in [Venue::Gate, Venue::Binance, Venue::Okx, Venue::Bitget] {
        let mut client = api(venue)?;
        let name = venue.contract("ETH_USDT")?;
        client.fixture = Some(Box::new(move |request| {
            assert_eq!(request.method(), reqwest::Method::GET);
            let url = request.url();
            let q = url.query().unwrap();
            assert!(q.contains("limit=100"));
            assert!(!q.contains("fixture-key"));
            let (mut row, path) = match venue {
                Venue::Gate => {
                    assert!(q.contains("type=fund") && q.contains(&format!("contract={name}")));
                    assert!(request.headers().contains_key("sign"));
                    assert!(q.contains(&format!("from={AT}&to={}", AT + 3599)));
                    (
                        json!({"id":"123","time":AT as f64+0.451,"type":"fund","change":"-0.01234567","contract":name}),
                        "/api/v4/futures/usdt/account_book",
                    )
                }
                Venue::Binance => {
                    assert!(
                        q.contains("incomeType=FUNDING_FEE")
                            && q.contains("signature=")
                            && q.contains(&format!("symbol={name}"))
                    );
                    (
                        json!({"tranId":123,"incomeType":"FUNDING_FEE","symbol":name,"asset":"USDT","time":MS,"income":"-0.01234567"}),
                        "/fapi/v1/income",
                    )
                }
                Venue::Okx => {
                    assert!(
                        q.contains("type=8")
                            && q.contains("ccy=USDT")
                            && q.contains(&format!("instId={name}"))
                    );
                    assert!(request.headers().contains_key("ok-access-sign"));
                    (
                        json!({"instType":"SWAP","type":"8","subType":"173","billId":"123","instId":name,"ccy":"USDT","pnl":"-0.01234567","balChg":"0","ts":MS.to_string()}),
                        "/api/v5/account/bills-archive",
                    )
                }
                Venue::Bitget => {
                    assert!(q.contains("category=USDT-FUTURES") && q.contains("coin=USDT"));
                    assert!(request.headers().contains_key("access-sign"));
                    (
                        json!({"id":"123","category":"USDT-FUTURES","symbol":name,"coin":"USDT","type":"CONTRACT_MAIN_SETTLE_FEE_USER_OUT","amount":"0.01234567","ts":MS.to_string()}),
                        "/api/v3/account/financial-records",
                    )
                }
            };
            assert_eq!(url.path(), path);
            let mut rows = vec![row.clone(), row.clone()];
            let field = match venue {
                Venue::Gate => "contract",
                Venue::Okx => "instId",
                _ => "symbol",
            };
            row[field] = json!(venue.contract("BTC_USDT")?);
            rows.push(row.clone());
            row[field] = json!(name);
            row[if venue == Venue::Binance {
                "incomeType"
            } else {
                "type"
            }] = json!("trade");
            rows.push(row);
            Ok(match venue {
                Venue::Okx => json!({"code":"0","data":rows}),
                Venue::Bitget if q.contains("cursor=page2") => {
                    json!({"code":"00000","data":{"list":rows,"cursor":""}})
                }
                Venue::Bitget => json!({"code":"00000","data":{"list":rows,"cursor":"page2"}}),
                _ => json!(rows),
            })
        }));
        let billing = Billing::new(Arc::new(client), venue, "ETH_USDT", "demo")?;
        let receipt = billing.statement(AT, None).await?.unwrap();
        assert!(receipt.valid(AT, AT + 3600));
        assert!(!receipt.valid(AT, AT + 10));
        assert_eq!(receipt.proof, Proof::AccountBook);
        assert_eq!(receipt.rows, 1);
        assert!(receipt.full_hour);
        assert_eq!(receipt.amount, 0.01234567);
        assert_eq!(
            billing.statement(AT, Some(receipt.reference)).await?,
            Some(receipt)
        );
        assert!(billing.statement(AT, Some([7; 32])).await.is_err());
        assert!(billing.statement(AT + 1, None).await.is_err());
        assert!(Billing::new(billing.api.clone(), venue, "ETH_USDT", "live").is_err());
    }
    Ok(())
}

#[test]
fn ledger_excludes_unverifiable_and_non_funding_changes() -> Result<()> {
    let mut lines = Entries::default();
    let row =
        json!({"contract":"ETH_USDT","time":AT,"type":"fund","change":"4.501","id":"payment"});
    for (key, other) in [
        ("time", json!(AT - 1)),
        ("time", json!(AT + 3600)),
        ("contract", json!("BTC_USDT")),
        ("type", json!("pnl")),
        ("type", json!("fee")),
        ("currency", json!("BTC")),
    ] {
        let mut r = row.clone();
        r[key] = other;
        lines.add(
            Venue::Gate,
            "ETH_USDT",
            AT * 1000,
            (AT + 3600) * 1000 - 1,
            &r,
        )?;
    }
    assert_eq!(lines.cash(Proof::AccountBook)?, None);
    for (field, value) in [
        ("id", json!("")),
        ("time", Value::Null),
        ("change", json!("NaN")),
        ("change", json!("1e999")),
    ] {
        let mut r = row.clone();
        r[field] = value;
        assert!(
            lines
                .add(Venue::Gate, "ETH_USDT", AT * 1000, MS, &r)
                .is_err()
        );
    }
    lines.add(Venue::Gate, "ETH_USDT", AT * 1000, MS, &row)?;
    assert_eq!(lines.cash(Proof::AccountBook)?.unwrap().amount, -4.501);
    assert!(lines.credit("payment".into(), AT * 1000, 12.).is_err());
    let mut lines = Entries::default();
    let r = json!({"instType":"SWAP","type":"8","subType":"174","billId":"124","instId":"ETH-USDT-SWAP","ccy":"USDT","pnl":"0","balChg":"4.4","ts":MS});
    lines.add(Venue::Okx, "ETH-USDT-SWAP", AT * 1000, MS, &r)?;
    assert_eq!(lines.cash(Proof::AccountBook)?.unwrap().amount, -4.4);
    Ok(())
}

#[test]
fn only_a_matching_gate_funding_payment_can_be_applied_directly() -> Result<()> {
    let api = billing(Venue::Gate)?;
    let args = api.login(MS)?.unwrap();
    assert_eq!(args["channel"], "futures.balances");
    assert_eq!(args["payload"], json!(["123456"]));
    assert_eq!(args["auth"]["SIGN"].as_str().unwrap().len(), 128);
    let row = json!({"time_ms":MS,"contract":"ETH_USDT","currency":"USDT","user":"123456","type":"fund","change":"0.00001003","balance":"5000"});
    let msg = |r: &Value| json!({"event":"update","channel":"futures.balances","result":[r]});
    let outcome = api.notice(&msg(&row), MS)?.unwrap();
    assert_eq!(outcome.at, AT);
    let Notice::Credit(c) = outcome.notice else {
        panic!("missing proof")
    };
    assert_eq!(c.proof, Proof::AccountPush);
    assert_eq!(c.amount, -0.00001003);
    assert_eq!(api.notice(&msg(&row), MS + 120001)?, None);
    for (field, bad) in [
        ("user", "100"),
        ("contract", "BTC_USDT"),
        ("currency", "BTC"),
        ("type", "fee"),
    ] {
        let mut r = row.clone();
        r[field] = json!(bad);
        assert_eq!(api.notice(&msg(&r), MS)?, None);
    }
    let mut r = row.clone();
    r.as_object_mut().unwrap().remove("contract");
    assert_eq!(api.notice(&msg(&r), MS)?.unwrap().notice, Notice::Check);
    Ok(())
}

#[test]
fn wallet_events_only_wake_an_authenticated_statement_read() -> Result<()> {
    for (venue, msg) in [
        (
            Venue::Binance,
            json!({"e":"ACCOUNT_UPDATE","T":MS,"a":{"m":"FUNDING_FEE","B":[{"a":"USDT","bc":"-5000"}]}}),
        ),
        (
            Venue::Okx,
            json!({"arg":{"channel":"balance_and_position"},"data":[{"pTime":MS.to_string(),"eventType":"funding_fee"}]}),
        ),
        (
            Venue::Bitget,
            json!({"arg":{"instType":"UTA","topic":"account"},"data":[{"equity":"5000"}],"ts":MS}),
        ),
    ] {
        let api = billing(venue)?;
        let login = api.login(MS)?;
        assert_eq!(login.is_some(), venue != Venue::Binance);
        let event = api.notice(&msg, MS)?.unwrap();
        assert_eq!(event.at, AT);
        assert_eq!(event.notice, Notice::Check);
        assert!(api.notice(&msg, MS + 120001)?.is_none());
    }
    Ok(())
}

#[test]
fn a_second_payment_must_preserve_the_first_row_even_if_the_total_looks_right() -> Result<()> {
    let mut a = Entries::default();
    a.credit("a".into(), MS, -0.35)?;
    let prior = a.cash(Proof::AccountBook)?.unwrap();
    a.credit("b".into(), MS + 4, 0.24)?;
    assert!(a.includes(prior.reference));
    let mut swapped = Entries::default();
    swapped.credit("a".into(), MS, 0.11)?;
    swapped.credit("c".into(), MS + 4, -0.22)?;
    assert!(!swapped.includes(prior.reference));
    Ok(())
}
