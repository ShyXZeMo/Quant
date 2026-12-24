use quantxzemo::{
    config::Job,
    domain::{Side, decode},
    engine::{Action, Engine, Reason, Step},
    exchange::replay_step,
    strategy::Timing,
};

fn example(short: bool) -> Job {
    let file: &[u8] = if short {
        include_bytes!("../examples/falling.json")
    } else {
        include_bytes!("../examples/rising.json")
    };
    decode(file).unwrap()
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

#[test]
fn two_hand_calculated_jobs() {
    for short in [false, true] {
        let job = example(short);
        let (e, steps) = replay(&job);
        let fills: Vec<_> = steps.iter().flat_map(|s| &s.fills).collect();
        let orders: Vec<_> = steps.iter().flat_map(|s| &s.orders).collect();
        let start = if short { 4 } else { 0 };
        assert_eq!(orders.len(), 2);
        assert_eq!(orders[0].signal_at, job.data.bars[start].ts);
        assert_eq!(orders[1].signal_at, job.data.bars[start + 2].ts);
        assert_eq!(orders[0].side, if short { Side::Short } else { Side::Long });
        let prices = if short {
            [105., 103., 101., 100.]
        } else {
            [100., 102., 106., 107.]
        };
        assert_eq!(fills.len(), 4);
        for (i, f) in fills.iter().enumerate() {
            assert_eq!(f.lots, [2, 1, 2, 1][i]);
            assert_eq!(f.remaining, [1, 0, 1, 0][i]);
            assert_eq!(f.price, prices[i]);
            assert_eq!(f.action, if i < 2 { Action::Open } else { Action::Close });
            assert_eq!(f.at, job.data.bars[start + i].ts);
            assert!((f.fee - prices[i] * f.lots as f64 * 0.001).abs() < 1e-10);
        }
        assert_eq!(e.account.stats.fees, if short { 0.615 } else { 0.621 });
        assert_eq!(e.account.stats.realized, if short { 11. } else { 17. });
        assert_eq!(e.account.cash, if short { 1010.385 } else { 1016.379 });
        assert_eq!(e.exposure(), [0, 0]);
        assert_eq!(e.account.orders().count(), 0);
    }
}

#[test]
fn delayed_visibility_and_no_phantom_end_fill() {
    let mut j = example(false);
    j.data.bars.truncate(3);
    j.data.bars[0].visible_at = Some(j.data.bars[0].ts + 1);
    let (e, s) = replay(&j);
    assert!(s[1].fills.is_empty());
    assert_eq!(s[2].fills[0].price, 102.);
    assert_eq!(e.exposure(), [2, 0]);
    assert_eq!(e.account.orders().next().unwrap().remaining(), 1);
}

#[test]
fn protection_cancels_unfilled_entry_and_precedes_new_risk() {
    let mut j = example(false);
    j.data.bars[1].mark = Some(85.);
    let (_, s) = replay(&j);
    assert_eq!(s[1].cancelled, [1]);
    assert_eq!(s[1].orders[0].reason, Reason::Stop);
    assert_eq!(s[2].fills[0].lots, 2);
}

#[test]
fn intrabar_first_confirmation_and_gap_rejection() {
    let mut j = example(false);
    j.strategy.timing = Timing::Intrabar;
    j.strategy.period_secs = 300;
    j.strategy.first = true;
    j.strategy.confirm_samples = 2;
    let (_, s) = replay(&j);
    assert!(s[0].signal.is_none());
    assert!(s[1].signal.is_some());
    assert!(s[2].signal.is_none());
    j.data.bars.remove(3);
    assert!(j.compile().is_err());
}
