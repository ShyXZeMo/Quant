//! Fixed frames from the original evaluator, including exact thresholds and missing values.
use quantxzemo::{
    domain::decode,
    strategy::{Clock, Frames, Plan, State, Var, import_strategy},
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Vector {
    frame: BTreeMap<String, Vec<Option<f64>>>,
    state: BTreeMap<String, f64>,
    groups: [Option<bool>; 5],
    risk: [Option<f64>; 6],
    stages: Vec<[Option<f64>; 2]>,
}

struct Input<'a> {
    vector: &'a Vector,
    slots: &'a [usize],
}

impl Frames for Input<'_> {
    fn value(&self, clock: Clock, slot: usize) -> Option<f64> {
        let source = match clock {
            Clock::Current => "cur",
            Clock::Previous => "prev",
            Clock::Clean => "bar",
            Clock::Higher(_) => "hour",
            Clock::Reference(_) | Clock::Sample(_) => return None,
        };
        let column = self.slots.iter().position(|&s| s == slot)?;
        self.vector.frame[source][column]
    }
}

fn close(actual: Option<f64>, expected: Option<f64>, i: usize) {
    match (actual, expected) {
        (Some(a), Some(e)) => assert!((a - e).abs() < 1e-9, "case {i}: {a} vs {e}"),
        _ => assert_eq!(actual, expected, "case {i}"),
    }
}

#[test]
fn legacy_groups_and_protection_match_at_boundaries() {
    let strategy = import_strategy(include_bytes!("fixtures/eth-a3-1-factors.json"))
        .unwrap()
        .strategy;
    let p = Plan::compile(&strategy).unwrap();
    let slots: Vec<_> = strategy
        .indicators
        .iter()
        .map(|v| p.library.slot(&v.id).unwrap())
        .collect();
    let groups = [
        &p.market,
        &p.entries[0],
        &p.entries[1],
        &p.exits[0],
        &p.exits[1],
    ];
    let (arm, giveback) = p.trailing.as_ref().unwrap();
    let risk = [
        p.size.as_ref().unwrap(),
        p.stop[0].as_ref().unwrap(),
        p.stop[1].as_ref().unwrap(),
        arm,
        giveback,
        p.wick.as_ref().unwrap(),
    ];
    let cases: Vec<Vector> = decode(include_bytes!("fixtures/legacy-groups.json")).unwrap();
    assert_eq!(cases.len(), 72);
    for (i, vector) in cases.iter().enumerate() {
        let input = Input {
            vector,
            slots: &slots,
        };
        let mut state = State::default();
        for (key, var) in [
            ("entry", Var::Entry),
            ("gain", Var::Gain),
            ("age", Var::Age),
            ("side", Var::Side),
            ("deviation", Var::Deviation),
        ] {
            state.set(var, vector.state[key]);
        }
        assert_eq!(
            groups.map(|g| g.evaluate(&input, &state)),
            vector.groups,
            "case {i}"
        );
        for (formula, expected) in risk.iter().zip(vector.risk) {
            close(formula.eval(&input, &state), expected, i);
        }
        assert_eq!(p.tighten.len(), vector.stages.len());
        for ((when, limit), pair) in p.tighten.iter().zip(&vector.stages) {
            close(when.eval(&input, &state), pair[0], i);
            close(limit.eval(&input, &state), pair[1], i);
        }
    }
}
