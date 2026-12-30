//! Offline, ordered signed-response fixtures. Any extra call (including a
//! permission-expanding fallback after a 403) fails the test.
use super::*;
use serde_json::json;
use std::future::ready;

const HELD: (&str, &str) = (POSITIONS, "holding=true&limit=100");
const SAMPLE: (&str, &str) = (POSITIONS, "holding=false&limit=1");

fn classic() -> Value {
    json!({"margin_mode":0, "currency":"USDT", "available":"45.5", "total":"50",
           "unrealised_pnl":"0", "in_dual_mode":false})
}

async fn fixture(
    account: Value,
    replies: Vec<((&str, &str), Value)>,
) -> Result<(String, Snapshot)> {
    let mut rows = std::iter::once(((ACCOUNT, ""), account)).chain(replies);
    let result = read(
        |path, query| {
            let (expected, value) = rows.next().expect("unexpected Gate request");
            assert_eq!((path, query), expected);
            ready(if value.get("label").is_some() {
                Err(RequestInfo::new(path, false).error(403, &value))
            } else {
                Ok(value)
            })
        },
        123,
        &Default::default(),
    )
    .await;
    assert!(rows.next().is_none(), "a required request was skipped");
    result
}

#[tokio::test]
async fn perpetual_read_is_sufficient_and_preserves_existing_identity() -> Result<()> {
    let mut a = classic();
    a["user"] = json!(123);
    let (id, snapshot) = fixture(a, vec![(HELD, json!([]))]).await?;
    assert_eq!(id, identity(Venue::Gate, &json!("123"))?);
    assert_eq!(snapshot.mode, "single");
    assert_eq!(snapshot.equity, Some(50.));
    assert_eq!(snapshot.available, 45.5);
    assert_eq!(snapshot.checked_at, 123);
    assert!(snapshot.positions.is_empty());
    assert!(serde_json::to_value(snapshot)?.get("user").is_none());
    Ok(())
}

#[tokio::test]
async fn signed_position_identifies_the_user_without_account_detail() -> Result<()> {
    let mut a = classic();
    a["margin_mode"] = json!("0");
    a["unrealised_pnl"] = json!("-2");
    let held = json!([{"contract":"ETH_USDT","size":"-0.125","user":"456",
                       "entry_price":"1120.0","unrealised_pnl":"-2"}]);
    let (id, s) = fixture(a, vec![(HELD, held)]).await?;
    assert_eq!(id, identity(Venue::Gate, &json!(456))?);
    assert_eq!(s.equity, Some(48.));
    assert_eq!(s.positions[0].size, -0.125);
    Ok(())
}

#[tokio::test]
async fn a_flat_record_is_only_an_identity_source_and_detail_is_last() -> Result<()> {
    let (id, s) = fixture(
        classic(),
        vec![
            (HELD, json!([])),
            (SAMPLE, json!([{"user":123,"size":"0"}])),
        ],
    )
    .await?;
    assert_eq!(id, identity(Venue::Gate, &json!(123))?);
    assert!(s.positions.is_empty());
    for sample in [json!([]), json!([{"size":"0"}])] {
        let (other, _) = fixture(
            classic(),
            vec![
                (HELD, json!([])),
                (SAMPLE, sample),
                ((DETAIL, ""), json!({"user_id":"123"})),
            ],
        )
        .await?;
        assert_eq!(id, other);
    }
    assert!(
        fixture(
            classic(),
            vec![
                (HELD, json!([])),
                (SAMPLE, json!([{"size":"1","user":123}]))
            ]
        )
        .await
        .is_err()
    );
    assert!(
        fixture(
            classic(),
            vec![
                (HELD, json!([])),
                (SAMPLE, json!([])),
                ((DETAIL, ""), json!({}))
            ]
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn reject_missing_incomplete_or_conflicting_inventory_and_malformed_ids() {
    let mut a = classic();
    a["user"] = json!(123);
    for body in [
        json!(null),
        json!({}),
        json!([{"user_id":"234","size":0}]),
        json!([{"size":"4"}]),
        Value::Array(vec![json!({"size":0}); 100]),
    ] {
        assert!(fixture(a.clone(), vec![(HELD, body)]).await.is_err());
    }
    for id in [
        json!(0),
        json!(-1),
        json!("0"),
        json!(false),
        json!(" 123"),
        json!("1.0"),
        json!("bad-key"),
    ] {
        a["user"] = id;
        assert!(fixture(a.clone(), vec![]).await.is_err());
    }
}

#[tokio::test]
async fn unified_identity_balance_and_locked_funds_require_a_signed_read() -> Result<()> {
    let mut a = classic();
    a["margin_mode"] = json!("3");
    let mut u = json!({"user_id":"123","balances":{"USDT":{"equity":"80","available":"26"}}});
    for locked in [false, true] {
        u["locked"] = json!(locked);
        let (id, s) = fixture(
            a.clone(),
            vec![(HELD, json!([])), ((UNIFIED, ""), u.clone())],
        )
        .await?;
        assert_eq!(id, identity(Venue::Gate, &json!(123))?);
        assert_eq!(s.available, if locked { 0. } else { 26. });
        assert_eq!(s.equity, Some(80.));
        assert_eq!(s.mode, "view");
    }
    a["user"] = json!(456);
    assert!(
        fixture(a, vec![(HELD, json!([])), ((UNIFIED, ""), u)])
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn ambiguous_account_modes_never_permit_execution() -> Result<()> {
    let mut a = classic();
    a["user_id"] = json!(123);
    for (mode, legacy, expected) in [
        ("single", true, "view"),
        ("dual", false, "view"),
        ("dual", true, "dual"),
        ("dual_plus", false, "view"),
        ("unknown", false, "view"),
        ("single", false, "single"),
    ] {
        a["position_mode"] = json!(mode);
        a["in_dual_mode"] = json!(legacy);
        assert_eq!(
            fixture(a.clone(), vec![(HELD, json!([]))]).await?.1.mode,
            expected
        );
    }
    a.as_object_mut().unwrap().remove("margin_mode");
    let (_, s) = fixture(a, vec![(HELD, json!([]))]).await?;
    assert_eq!(s.mode, "view");
    assert_eq!(s.equity, None);
    Ok(())
}

#[tokio::test]
async fn denied_reads_stop_at_the_exact_step_without_retry_or_fallback() {
    let denied = json!({"label":"FORBIDDEN","message":"never echo private data"});
    let mut unified = classic();
    unified["margin_mode"] = json!(2);
    for (a, replies, step) in [
        (denied.clone(), vec![], "USDT 永续账户"),
        (classic(), vec![(HELD, denied.clone())], "USDT 永续持仓"),
        (
            classic(),
            vec![(HELD, json!([])), (SAMPLE, denied.clone())],
            "USDT 永续持仓",
        ),
        (
            unified,
            vec![(HELD, json!([])), ((UNIFIED, ""), denied.clone())],
            "统一账户余额",
        ),
        (
            classic(),
            vec![
                (HELD, json!([])),
                (SAMPLE, json!([])),
                ((DETAIL, ""), denied),
            ],
            "账户身份",
        ),
    ] {
        let message = fixture(a, replies).await.err().unwrap().to_string();
        assert!(message.contains(step) && message.contains("HTTP 403 · FORBIDDEN"));
        assert!(!message.contains("private data"));
    }
}
