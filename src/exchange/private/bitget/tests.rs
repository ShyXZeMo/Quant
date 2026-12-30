//! Isolated configuration fixtures. No exchange client or credentials needed.
use super::*;
use std::{
    cell::{Cell, RefCell},
    future::ready,
};

fn target(margin: MarginMode) -> Target<'static> {
    Target {
        name: "ETHUSDT",
        margin,
        mode: PositionMode::Dual,
        leverage: 150,
    }
}
fn settings(margin: &str, leverage: Value) -> Value {
    json!({"holdMode":"hedge_mode","symbolConfigList":[
        {"category":"USDT-FUTURES","symbol":"BTCUSDT","marginMode":"isolated","leverage":"5"},
        {"category":"USDT-FUTURES","symbol":"ETHUSDT","marginMode":margin,"leverage":leverage}
    ]})
}
#[test]
fn profile_defaults_are_strict_and_margin_never_changes_direction() {
    assert_eq!(
        MarginMode::from_profile(&json!({})).unwrap(),
        MarginMode::Isolated
    );
    for (id, mode) in [
        ("isolated", MarginMode::Isolated),
        ("crossed", MarginMode::Crossed),
    ] {
        let p = json!({"bitget_margin_mode":id});
        assert_eq!(MarginMode::from_profile(&p).unwrap(), mode);
    }
    for value in [
        json!(false),
        json!("hedge_mode"),
        Value::Null,
        json!("cross"),
    ] {
        assert!(MarginMode::from_profile(&json!({"bitget_margin_mode":value})).is_err());
    }
}
#[test]
fn one_exact_setting_is_required_and_ambiguous_data_cannot_trigger_a_write() -> Result<()> {
    let t = target(MarginMode::Crossed);
    let mut both = settings("isolated", json!("10"));
    let row = settings("crossed", json!("150"))["symbolConfigList"][1].clone();
    both["symbolConfigList"]
        .as_array_mut()
        .unwrap()
        .push(row.clone());
    assert!(t.changes(&both)?.is_empty());
    t.verify(&both)?;
    both["symbolConfigList"].as_array_mut().unwrap().push(row);
    assert!(t.changes(&both).is_err());
    for bad in [
        json!({"holdMode":"hedge_mode"}),
        json!({"holdMode":"hedge_mode","symbolConfigList":[null]}),
        json!({"holdMode":"hedge_mode","symbolConfigList":[{"symbol":"ETHUSDT"}]}),
        settings("crossed", json!("bad")),
        settings("?", json!("1")),
        settings("crossed", json!([])),
    ] {
        assert!(t.changes(&bad).is_err());
    }
    let mut wrong = settings("crossed", json!(50));
    wrong["holdMode"] = json!("one_way_mode");
    assert!(t.changes(&wrong).is_err());
    let missing = json!({"holdMode":"hedge_mode","symbolConfigList":[]});
    assert!(t.verify(&missing).is_err());
    assert_eq!(t.changes(&missing)?.len(), 1);
    Ok(())
}

#[test]
fn account_level_stops_impossible_or_transitional_changes_before_writing() -> Result<()> {
    let cross = target(MarginMode::Crossed);
    let isolated = target(MarginMode::Isolated);
    let mut s = settings("isolated", json!("150"));
    s["accountLevel"] = json!("isolated");
    assert!(
        cross
            .changes(&s)
            .unwrap_err()
            .to_string()
            .contains("不支持合约全仓")
    );
    assert!(isolated.changes(&s)?.is_empty());
    for level in ["basic", "advanced"] {
        s["accountLevel"] = json!(level);
        assert_eq!(cross.changes(&s)?.len(), 1);
        assert!(isolated.changes(&s)?.is_empty());
    }
    for phase in ["upgrading", "switching"] {
        s["accountMode"] = json!(phase);
        assert!(cross.changes(&s).is_err());
        assert!(isolated.verify(&s).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn applies_cross_once_reads_back_and_skips_matching_configuration() -> Result<()> {
    let t = target(MarginMode::Crossed);
    let before = settings("isolated", json!(["10", "12"]));
    let after = settings("crossed", json!("150"));
    let writes = RefCell::new(Vec::new());
    let reads = Cell::new(0);
    let read = || {
        let n = reads.get();
        reads.set(n + 1);
        ready(Ok(if n < 2 { before.clone() } else { after.clone() }))
    };
    let change = |body| {
        writes.borrow_mut().push(body);
        ready(Ok(()))
    };
    assert!(t.apply(read, change).await?);
    assert_eq!(reads.get(), 3);
    assert!(!t.apply(read, change).await?);
    assert_eq!(
        writes.into_inner(),
        vec![
            json!({"symbol":"ETHUSDT","category":"USDT-FUTURES","marginMode":"crossed","leverage":"150"})
        ]
    );
    Ok(())
}
#[tokio::test]
async fn isolated_updates_are_guarded_per_side_and_bad_readback_blocks_start() -> Result<()> {
    let t = target(MarginMode::Isolated);
    let old = settings("crossed", json!(2));
    let changes = t.changes(&old)?;
    assert_eq!(changes.len(), 2);
    for (body, side) in changes.iter().zip(["long", "short"]) {
        assert_eq!(
            body,
            &json!({"category":"USDT-FUTURES","symbol":"ETHUSDT","marginMode":"isolated","posSide":side,"leverage":"150"})
        );
    }
    let writes = Cell::new(0);
    let fail = t
        .apply(
            || ready(Ok(old.clone())),
            |_| {
                writes.set(writes.get() + 1);
                ready(Err(anyhow::anyhow!("拒绝或未确认")))
            },
        )
        .await;
    assert!(fail.is_err());
    assert_eq!(writes.get(), 1);
    writes.set(0);
    let not_confirmed = t
        .apply(
            || ready(Ok(old.clone())),
            |_| {
                writes.set(writes.get() + 1);
                ready(Ok(()))
            },
        )
        .await;
    assert!(not_confirmed.is_err());
    assert_eq!(writes.get(), 2);
    let fresh = settings("isolated", json!(["150", "150"]));
    t.verify(&fresh)?;
    Ok(())
}

#[tokio::test]
async fn setting_reads_retry_transient_errors_but_never_repeat_writes_or_rejections() -> Result<()>
{
    use crate::exchange::private::ReadUnavailable;
    let t = target(MarginMode::Crossed);
    for outage in [true, false] {
        let reads = Cell::new(0);
        let writes = Cell::new(0);
        let read = || {
            let n = reads.get();
            reads.set(n + 1);
            ready(match (outage, n) {
                (true, 0 | 2) => Err(ReadUnavailable(0).into()),
                (true, 1) | (false, 0) => Ok(settings("isolated", json!(["10", "12"]))),
                (true, 3) => Ok(settings("crossed", json!("150"))),
                (false, 1) => Err(anyhow::anyhow!("permission denied")),
                _ => panic!("unexpected retry"),
            })
        };
        let result = t
            .apply(read, |_| {
                writes.set(writes.get() + 1);
                ready(Ok(()))
            })
            .await;
        assert_eq!(result.is_ok(), outage);
        assert_eq!(writes.get(), 1);
        assert_eq!(reads.get(), if outage { 4 } else { 2 });
    }
    Ok(())
}
