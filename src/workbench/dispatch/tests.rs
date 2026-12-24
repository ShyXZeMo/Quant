use super::*;
use crate::{
    domain::Bar,
    engine::{Action, Receipt},
};
use serde_json::Value;

fn snapshot(positions: Value) -> Snapshot {
    serde_json::from_value(
        json!({"checked_at":100,"equity":1000,"available":500,"unrealized":0,
        "mode":"dual","positions":positions}),
    )
    .unwrap()
}

#[test]
fn matching_net_exposure_cannot_hide_missing_duplicate_or_foreign_legs() -> Result<()> {
    let i = crate::domain::Instrument {
        exchange: "gate".into(),
        symbol: "ETH_USDT".into(),
        tick_size: 0.01,
        lot_size: 0.1,
        contract_size: 1.,
    };
    let leg = |size: f64| json!({"symbol":"ETH_USDT","size":size,"entry":2000,"pnl":0});
    let check = |rows| inventory(&i, PositionMode::Dual, [3, 3], &snapshot(rows));
    check(json!([leg(-0.3), leg(0.3)]))?;
    for rows in [
        json!([]),
        json!([leg(0.3), leg(0.3)]),
        json!([leg(0.1), leg(-0.1)]),
        json!([leg(0.31), leg(-0.31)]),
    ] {
        assert!(check(rows).is_err());
    }
    let mut wrong = leg(0.3);
    wrong["symbol"] = json!("BTC_USDT");
    assert!(check(json!([wrong, leg(-0.3)])).is_err());
    assert!(inventory(&i, PositionMode::Single, [0, 0], &snapshot(json!([]))).is_err());
    Ok(())
}

fn fill(o: &Order, price: f64) -> ExternalFill {
    ExternalFill {
        id: format!("trade{}", o.id),
        receipt: Receipt {
            order_id: o.id,
            at: o.visible_at + 1,
            visible_at: o.visible_at + 2,
            lots: o.remaining(),
            price,
            fee: 0.01,
        },
    }
}

#[tokio::test]
async fn exchange_session_records_both_legs_and_same_bar_exits() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let mut raw: Value = serde_json::from_str(include_str!("../../../examples/rising.json"))?;
    let s = &mut raw["strategy"];
    s["hedge"] = json!(true);
    s["groups"]["short"] = json!({"mode":"all","rows":[{"formula":"cur.body < 0","weight":1}]});
    for key in ["exit_long", "exit_short"] {
        s["groups"][key] =
            json!({"mode":"all","rows":[{"formula":"abs(cur.body) < 0.1","weight":1}]});
    }
    let mut job: Job = serde_json::from_value(raw)?;
    job.instrument.exchange = "gate".into();
    let first = job.data.bars[0];
    let bar = |k, open: f64, close: f64| Bar {
        ts: first.ts + 60_i64 * k,
        open,
        high: open.max(close),
        low: open.min(close),
        close,
        liquidity_lots: None,
        ..first
    };
    job.data.trade_from = Some(first.ts);
    job.data.bars.truncate(1);
    let trader = Trader::open(&db, "test", "hedge", &job, true, false).await?;
    let mut session = Session::arm(trader, job).await?;
    let long = session.advance(bar(1, 100., 101.), vec![]).await?;
    assert_eq!(long.len(), 1);
    assert_eq!(long[0].side, Side::Long);
    let f = fill(&long[0], 101.);
    assert_eq!(session.exposure_after(std::slice::from_ref(&f))?, [3, 0]);
    let short = session.advance(bar(2, 101., 100.), vec![f]).await?;
    assert_eq!(short.len(), 1);
    assert_eq!(short[0].side, Side::Short);
    let pending = vec![fill(&short[0], 100.)];
    assert_eq!(session.exposure_after(&pending)?, [3, 3]);
    assert!(session.initial_stop(Side::Long, &pending)? < 101.);
    assert!(session.initial_stop(Side::Short, &pending)? > 100.);
    let mut exits = session.advance(bar(3, 104., 104.), pending).await?;
    assert_eq!(exits.len(), 2);
    assert!(exits.iter().all(|o| o.action == Action::Close));
    assert!(order_batch(PositionMode::Single, &mut exits).is_err());
    order_batch(PositionMode::Dual, &mut exits)?;
    let mut duplicate = exits.clone();
    duplicate[1].side = duplicate[0].side;
    assert!(order_batch(PositionMode::Dual, &mut duplicate).is_err());
    let mut mixed = exits.clone();
    mixed[0].action = Action::Open;
    order_batch(PositionMode::Dual, &mut mixed)?;
    assert_eq!(mixed[0].action, Action::Close);
    let mut fills = vec![fill(&exits[0], 104.)];
    let after_one = session.exposure_after(&fills)?;
    assert_eq!(after_one[exits[0].side.index()], 0);
    assert_eq!(after_one[exits[1].side.index()], 3);
    fills.push(fill(&exits[1], 104.));
    assert_eq!(session.exposure_after(&fills)?, [0, 0]);
    assert_eq!(session.exposure_after(&[])?, [3, 3]);
    session.advance(bar(4, 104., 104.), fills).await?;
    assert_eq!(session.exposure_after(&[])?, [0, 0]);
    Ok(())
}
