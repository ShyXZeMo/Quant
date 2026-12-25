use quantxzemo::{
    config::Job,
    domain::{Bar, Side, decode},
    engine::{Action, Engine, Reason, Step},
    exchange::replay_step,
    strategy::{Group, Sizing},
};
use serde_json::json;

fn source() -> Job {
    let mut job: Job = decode(include_bytes!("../examples/rising.json")).unwrap();
    for b in &mut job.data.bars {
        b.liquidity_lots = None;
    }
    job.strategy.groups.exit_long = Group::default();
    job.simulation.fee_bps = 0.;
    job
}
fn replay(job: &Job) -> (Engine, Vec<Step>) {
    let plan = job.compile().unwrap();
    let mut engine = Engine::new(job, &plan);
    let steps = job
        .data
        .bars
        .iter()
        .map(|b| replay_step(&mut engine, job, &plan, *b).unwrap())
        .collect();
    (engine, steps)
}
fn group(formula: &str) -> Group {
    serde_json::from_value(json!({"mode":"all","rows":[{"formula":formula}]})).unwrap()
}

#[test]
fn first_known_announcement_cancels_only_entry_remainder() {
    let mut j = source();
    j.data.bars[1].liquidity_lots = Some(1);
    j.data.events = decode(include_bytes!("../examples/public/events.json")).unwrap();
    j.strategy.events = Some(
        serde_json::from_value(json!({"sources":["demo"],"max_age_secs":500,"freeze_secs":120}))
            .unwrap(),
    );
    j.strategy.groups.exit_long = group("event_count > 0");
    let (_, out) = replay(&j);
    assert!(out[0].signal.as_ref().unwrap().allowed);
    assert_eq!(out[1].cancelled, [1]);
    assert_eq!(out[1].point.long_lots, 1);
    assert!(!out[1].signal.as_ref().unwrap().allowed);
    assert_eq!(out[1].orders[0].action, Action::Close);
    assert_eq!(out[2].point.long_lots, 0);
    j.strategy.events.as_mut().unwrap().require_fresh = true;
    j.strategy.events.as_mut().unwrap().sources = vec!["absent".into()];
    assert_eq!(replay(&j).0.orders, 0);
}

#[test]
fn score_and_confirm_use_only_closed_higher_frame_and_trained_model() {
    let mut j = source();
    j.strategy.confirm_samples = 2;
    j.strategy.model = Some(
        serde_json::from_value(json!({
            "id":"score","version":"v1","trained_until":j.data.bars[4].ts,"bias":0.,
            "features":[{"formula":"m5.body","weight":0.5}],"logistic":true
        }))
        .unwrap(),
    );
    j.strategy.groups.long=serde_json::from_value(json!({"mode":"score","threshold":0.73,"rows":[
        {"formula":"model_score","weight":3},
        {"group":{"mode":"count","threshold":1,"rows":[{"formula":"m5.body == 5"},{"formula":"price > 120"}]}}
    ]})).unwrap();
    let (_, s) = replay(&j);
    assert!(s[..6].iter().all(|p| p.orders.is_empty()));
    assert_eq!(s[6].orders[0].side, Side::Long);
    // No references to this value are permitted before the 5th minute.
    j.strategy.model.as_mut().unwrap().trained_until = 0;
    j.strategy.confirm_samples = 1;
    let (_, s) = replay(&j);
    assert!(s[..4].iter().all(|p| p.orders.is_empty()));
    assert_eq!(s[4].orders.len(), 1);
}

#[test]
fn staged_remainder_reduction_and_peak_work_without_trailing() {
    let mut j = source();
    j.strategy.stages = serde_json::from_value(
        json!({"pilot_pct":70,"max_adds":2,"reductions":[{"when":"peak >= 10","pct":50}]}),
    )
    .unwrap();
    let (e, s) = replay(&j);
    assert_eq!(s[0].orders[0].lots, 2);
    assert_eq!(s[1].orders[0].action, Action::Add);
    assert_eq!(s[1].orders[0].lots, 1);
    assert_eq!(s[2].orders[0].action, Action::Reduce);
    assert_eq!(s[3].fills[0].lots, 1);
    assert_eq!(e.exposure(), [2, 0]);
}

#[test]
fn staged_pullback_checks_elapsed_time_cap_and_remaining_stop_budget() {
    let mut j = source();
    j.data.bars.truncate(4);
    j.strategy.sizing = Sizing::Ratio { pct: 100. };
    j.strategy.risk.max_notional_usdt = Some(810.);
    j.strategy.stages = serde_json::from_value(json!({
        "pilot_pct":50, "max_adds":1, "pullback_pct":0.7,
        "add_delay_secs":60, "reserve_risk_usdt":63.
    }))
    .unwrap();
    for b in &mut j.data.bars[1..] {
        b.low = 98.;
        b.close = 99.;
    }
    j.data.bars[2].open = 99.;
    let (_, s) = replay(&j);
    assert_eq!(s[0].orders[0].budget_lots, 8);
    assert_eq!(s[0].orders[0].lots, 4);
    assert_eq!(s[1].orders[0].reason, Reason::Pullback);
    assert_eq!(s[1].orders[0].lots, 2);
    assert_eq!(s[2].point.long_lots, 6);
    assert!(s[2].orders.is_empty());

    j.strategy.stages.add_delay_secs = 120;
    let (_, s) = replay(&j);
    assert!(s[1].orders.is_empty());
    assert_eq!(s[2].orders[0].reason, Reason::Pullback);
    j.strategy.stages.reserve_risk_usdt = Some(40.);
    let (_, s) = replay(&j);
    assert_eq!(s[1].point.long_lots, 4);
    assert!(s[2].orders.is_empty());

    // Reducing a single account's cap changes the pilot and its add, without
    // letting either order exceed the plan fixed at the first signal.
    j.strategy.risk.max_notional_usdt = Some(410.);
    let (_, s) = replay(&j);
    assert_eq!(s[0].orders[0].lots, 2);
    assert_eq!(s[2].orders[0].lots, 1);
    assert_eq!(s[3].point.long_lots, 3);
}

#[test]
fn failed_pilot_remainder_cannot_reopen_as_a_pullback() {
    let mut j = source();
    j.strategy.sizing = Sizing::Lots { lots: 8 };
    j.strategy.stages = serde_json::from_value(json!({
        "pilot_pct":50,"max_adds":1,"pullback_pct":0.7,
        "add_delay_secs":60,"reserve_risk_usdt":150.
    }))
    .unwrap();
    j.data.bars[1].liquidity_lots = Some(2);
    j.data.bars[1].close = 99.;
    j.data.bars[2].close = 98.;
    j.data.bars[2].low = 98.;
    j.strategy.groups.market = group("price != 99");
    let (_, s) = replay(&j);
    assert_eq!(s[1].cancelled, [1]);
    assert!(s[2].orders.is_empty());
    assert_eq!(s[2].point.long_lots, 2);
}

#[test]
fn independent_net_breakeven_and_trailing_stops_respect_activation() {
    let mut j = source();
    j.data.bars[3].close = 102.;
    j.data.bars[3].low = 102.;
    j.data.bars[4].close = 100.;
    j.data.bars[4].low = 100.;
    j.strategy.risk.breakeven_pct = Some(4.);
    let (_, s) = replay(&j);
    assert!(s[3].orders.is_empty());
    assert_eq!(s[4].orders[0].reason, Reason::Stop);
    j.strategy.risk.breakeven_pct = None;
    j.strategy.risk.trailing_points_pct = Some(2.5);
    let (_, s) = replay(&j);
    assert_eq!(s[3].orders[0].reason, Reason::Trail);
    j.strategy.risk.trailing_points_pct = Some(6.);
    let (_, s) = replay(&j);
    assert!(s[4].orders.is_empty());
}

#[test]
fn gap_reprices_budget_before_execution_and_funding_is_signed() {
    let mut j = source();
    j.strategy.sizing = Sizing::Lots { lots: 9 };
    j.data.bars.truncate(2);
    j.data.bars[1] = Bar {
        open: 200.,
        close: 200.,
        high: 200.,
        low: 200.,
        funding_bps: Some(10.),
        ..j.data.bars[1]
    };
    let (e, s) = replay(&j);
    assert_eq!(s[1].fills[0].lots, 5);
    assert_eq!(e.account.cash, 999.);
    j.strategy.groups.short = std::mem::take(&mut j.strategy.groups.long);
    let (e, _) = replay(&j);
    assert_eq!(e.exposure(), [0, 5]);
    assert_eq!(e.account.cash, 1001.);
}

#[test]
fn separate_hedge_budgets_never_net_against_each_other() {
    let mut j = source();
    j.strategy.hedge = true;
    j.strategy.risk.max_notional_usdt = Some(600.);
    j.strategy.risk.long_share_pct = Some(60.);
    j.strategy.sizing = Sizing::Ratio { pct: 100. };
    j.strategy.groups.short = group("cur.body < 0");
    let (e, s) = replay(&j);
    assert_eq!(s[0].orders[0].lots, 3);
    assert_eq!(s[4].orders[0].lots, 2);
    assert_eq!(e.exposure(), [3, 2]);
    j.strategy.hedge = false;
    assert!(j.compile().is_err());
}

#[test]
fn daily_limits_freeze_adds_but_not_stops_or_forced_exits() {
    let mut j = source();
    j.strategy.risk.daily_loss_pct = Some(1.);
    j.data.bars[1].mark = Some(94.);
    j.data.bars[2].mark = Some(88.);
    let (e, s) = replay(&j);
    assert!(e.account.paused);
    assert!(s[1].orders.is_empty());
    assert_eq!(s[2].orders[0].reason, Reason::Stop);
    assert_eq!(e.exposure(), [0, 0]);
    assert_eq!(e.orders, 2);
    j.strategy.leverage = 10;
    j.strategy.sizing = Sizing::Lots { lots: 60 };
    j.data.bars[1].mark = Some(75.);
    let (e, s) = replay(&j);
    assert_eq!(e.account.stats.maintenance_calls, 1);
    assert_eq!(s[1].orders[0].reason, Reason::Maintenance);
}

#[test]
fn reports_only_identify_scores_referenced_by_a_rule() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut job = source();
    job.strategy.model = Some(serde_json::from_value(json!({
        "id":"entry","version":"v3","trained_until":job.data.bars[8].ts,
        "bias":0., "features":[{"formula":"price","weight":1.}]
    }))?);
    let run = |job: &Job, name: &str| {
        quantxzemo::backtest::run(job, root.path(), &root.path().join(name), None, |_, _| {
            Ok(())
        })
    };
    let ordinary = run(&job, "ordinary")?;
    assert!(ordinary.model_version.is_none() && ordinary.orders > 0);
    job.strategy.groups.long = group("model_score > 0");
    let waiting = run(&job, "waiting")?;
    assert_eq!(waiting.model_version.as_deref(), Some("entry@v3"));
    assert_eq!(waiting.orders, 0);
    job.strategy.model.as_mut().unwrap().trained_until = job.data.bars[1].ts;
    let active = run(&job, "active")?;
    assert_eq!(active.model_version.as_deref(), Some("entry@v3"));
    assert!(active.orders > 0);
    Ok(())
}

#[test]
fn ordinary_strategies_have_one_book_and_no_implicit_scoring_gate() {
    let mut job = source();
    let normal = replay(&job).0;
    let state = serde_json::to_value(&normal).unwrap();
    assert!(state.get("reference").is_none());
    assert!(state.get("shadow_confirmation").is_none());
    job.strategy.model = Some(
        serde_json::from_value(json!({
            "id":"unused","version":"v1","trained_until":job.data.bars[8].ts,
            "bias":0., "features":[{"formula":"m5.body","weight":0.5}]
        }))
        .unwrap(),
    );
    assert!(!job.compile().unwrap().uses_model());
    assert_eq!(
        normal.account.stats.fills,
        replay(&job).0.account.stats.fills
    );
    job.strategy.sizing = Sizing::Settled {
        fraction: 0.5,
        min_trades: 20,
    };
    assert!(job.compile().unwrap_err().to_string().contains("回测"));
}

#[test]
fn flagged_wicks_do_not_activate_a_trail_and_confirmation_skips_warmup() {
    let mut j = source();
    j.strategy.risk.trailing =
        Some(serde_json::from_value(json!({"activation":"4","giveback":"30"})).unwrap());
    j.data.bars[1].high = 120.;
    let (_, s) = replay(&j);
    assert_eq!(s[1].orders[0].reason, Reason::Trail);
    j.strategy.risk.wick = Some("deviation > 10".into());
    let (_, s) = replay(&j);
    assert!(s[1].orders.is_empty());
    j.strategy.warmup = 3;
    j.strategy.confirm_samples = 2;
    let (_, s) = replay(&j);
    assert!(s[..3].iter().all(|t| t.signal.is_none()));
    assert!(s[3].signal.is_some());
}

fn two_stage_job() -> Job {
    let mut j = source();
    j.data.bars.truncate(6);
    j.strategy.sizing = Sizing::Lots { lots: 8 };
    j.strategy.stages = serde_json::from_value(json!({
        "pilot_pct":50,"max_adds":2,"pullback_pct":1.,"deep_pullback_pct":3.,
        "reserve_risk_usdt":300.,"add_delay_secs":60
    }))
    .unwrap();
    for (b, (open, close)) in j.data.bars[1..].iter_mut().zip([
        (100., 98.),
        (98., 97.),
        (97., 96.),
        (96., 96.),
        (96., 96.),
    ]) {
        b.open = open;
        b.close = close;
        b.low = 95.;
        b.high = 100.;
    }
    j
}

#[test]
fn second_threshold_uses_the_filled_pilot_and_the_shared_plan() {
    let mut j = two_stage_job();
    let (engine, s) = replay(&j);
    let fills: Vec<_> = s.iter().flat_map(|v| &v.fills).collect();
    assert_eq!(fills.len(), 3);
    assert_eq!(fills[0].price, 100.);
    assert_eq!(fills[1].price, 98.);
    assert_eq!(fills[2].price, 97.);
    assert!(fills[1..].iter().all(|f| f.reason == Reason::Pullback));
    assert!(engine.exposure()[0] <= 8);
    let pos = engine.account.legs[0].position.as_ref().unwrap();
    assert_eq!(pos.adds, 2);
    assert_eq!(pos.pilot_price, Some(100.));
    assert!(pos.avg < 100.);
    j.strategy.stages.deep_pullback_pct = Some(1.);
    assert!(j.compile().is_err());
    j.strategy.stages.deep_pullback_pct = None;
    assert!(j.compile().is_err());
}

#[test]
fn a_cancelled_first_add_and_a_depleted_budget_both_block_the_second() {
    let mut j = two_stage_job();
    j.strategy.groups.market = group("price != 97");
    j.data.bars[2].liquidity_lots = Some(1);
    let (_, s) = replay(&j);
    assert_eq!(s[2].cancelled, [2]);
    assert!(s[2..].iter().all(|step| step.orders.is_empty()));
    let mut j = two_stage_job();
    j.strategy.stages.reserve_risk_usdt = Some(1.);
    let (_, s) = replay(&j);
    assert!(s[1..].iter().all(|step| step.orders.is_empty()));
}
