//! Synthetic intrabar quotes, fills and cancellations.
use super::*;
#[test]
fn forming_component_signals_use_the_last_fit_and_record_one_closed_sample() -> Result<()> {
    use serde_json::{json, to_value};
    let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
    let d = json!({"fit":{"window":{"cadence":"latest","months":2,"minimum":4},"penalty":1},
            "warmup_months":0,"horizons_hours":[1],"max_delay_secs":60,
            "max_open_delay_secs":10,"discard_month_crossings":false});
    job.strategy.period_secs = 300;
    job.strategy.timing = crate::strategy::Timing::Intrabar;
    job.strategy.first = true;
    job.strategy.stages.components = Some(Box::new(serde_json::from_value(json!({
        "screen":{"direction":d,"rules":[{"name":"reverse","when":"rank >= 0","set":{"side":"-raw"}}]},
        "price":{"kind":"rolling","calibration":d}
    }))?));
    let mut first = job.data.bars[0];
    first.close = first.open;
    job.data.bars[0] = first;
    let start = first.ts - 60;
    job.data.warmup_5m = (-110..=0)
        .map(|offset| Bar {
            ts: start + offset * 300,
            ..first
        })
        .collect();
    job.data.trade_from = Some(start);
    let plan = job.compile()?;
    let mut engine = Engine::new(&job, &plan);
    engine.advance(&job, &plan, first, &[])?;
    let second = job.data.bars[1];
    let tick = Bar {
        ts: first.ts,
        ..second
    };
    let initial = to_value(&engine.learning)?["features"].clone();
    let step = engine.intrabar(&job, &plan, tick, first.ts * 1000 + 200, &[])?;
    assert_eq!(step.signal.as_ref().map(|s| s.side), Some(Side::Short));
    for n in 2..=20 {
        let now = first.ts * 1000 + 200 * n;
        let step = engine.intrabar(
            &job,
            &plan,
            Bar {
                ts: now / 1000,
                ..tick
            },
            now,
            &[],
        )?;
        assert!(step.signal.is_none());
    }
    let open = to_value(&engine.learning)?;
    assert_eq!(open["features"], initial);
    assert_eq!(open["screen"]["direction"]["pending"], json!([]));
    assert_eq!(open["price"]["pending"], json!([]));
    let mut restored: Engine = serde_json::from_slice(&serde_json::to_vec(&engine)?)?;
    for e in [&mut engine, &mut restored] {
        let step = e.advance(&job, &plan, second, &[])?;
        assert!(step.signal.is_none());
        let data = to_value(&e.learning)?;
        assert_eq!(
            data["screen"]["direction"]["pending"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(data["price"]["pending"].as_array().unwrap().len(), 1);
    }
    assert_eq!(to_value(&engine)?, to_value(&restored)?);
    Ok(())
}

fn active_components(c: serde_json::Value) -> Result<(Job, Plan, Engine, Order)> {
    let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
    job.strategy.period_secs = 300;
    job.strategy.timing = crate::strategy::Timing::Intrabar;
    job.strategy.first = true;
    job.strategy.stages.components = Some(Box::new(serde_json::from_value(c)?));
    let b = job.data.bars[0];
    let start = b.ts - 60;
    job.data.warmup_5m = (-110..=0)
        .map(|i| Bar {
            ts: start + 300 * i,
            ..b
        })
        .collect();
    job.data.trade_from = Some(start);
    let plan = job.compile()?;
    let mut engine = Engine::new(&job, &plan);
    let step = engine.advance(&job, &plan, b, &[])?;
    let order = step.orders.into_iter().next().context("未生成入场")?;
    assert_eq!((order.action, order.lots), (Action::Open, 3));
    Ok((job, plan, engine, order))
}
fn receipt(o: &Order, lots: i64) -> Receipt {
    Receipt {
        order_id: o.id,
        at: o.visible_at + 1,
        visible_at: o.visible_at + 1,
        lots,
        price: 100.,
        fee: 0.1 * lots as f64,
    }
}
#[test]
fn net_target_only_activates_for_filled_orders_and_includes_costs() -> Result<()> {
    let (job, plan, mut e, open) = active_components(serde_json::json!({
        "sizing":[{"name":"target","when":"side > 0","set":{"net_bps":"190"}}]
    }))?;
    let bar = job.data.bars[1];
    let partial = e.advance(&job, &plan, bar, &[receipt(&open, 1)])?;
    assert!(partial.orders.is_empty());
    assert_eq!(e.exposure(), [1, 0]);
    let taken = e.advance(
        &job,
        &plan,
        Bar {
            ts: bar.ts + 60,
            close: 103.,
            ..bar
        },
        &[receipt(&open, 2)],
    )?;
    assert_eq!(
        (taken.orders[0].action, taken.orders[0].lots),
        (Action::Close, 3)
    );
    Ok(())
}
#[test]
fn ladder_uses_filled_quantity_after_cancel_and_never_spends_a_level_twice() -> Result<()> {
    let (job, plan, mut e, open) = active_components(serde_json::json!({
        "ladder":{"levels":[[0.1,0.75]],"budget":1,"buffer":0},
        "protection":[{"name":"trim","when":"net > 0","set":{"advance":"1"}}]
    }))?;
    let b = job.data.bars[1];
    let step = e.advance(&job, &plan, b, &[receipt(&open, 3)])?;
    let trim = &step.orders[0];
    assert_eq!((trim.action, trim.lots), (Action::Reduce, 2));
    let at = |n: i64| Bar {
        ts: b.ts + n * 60,
        ..b
    };
    let step = e.advance(&job, &plan, at(1), &[receipt(trim, 1)])?;
    assert!(step.orders.is_empty());
    let cancelled = e.account.legs[0].order.take().unwrap();
    assert_eq!(cancelled.remaining(), 1);
    let re = e.advance(&job, &plan, at(2), &[])?;
    assert_eq!(
        (re.orders[0].action, re.orders[0].lots),
        (Action::Reduce, 1)
    );
    let done = e.advance(&job, &plan, at(3), &[receipt(&re.orders[0], 1)])?;
    assert!(done.orders.is_empty());
    assert_eq!(e.exposure(), [1, 0]);
    Ok(())
}
