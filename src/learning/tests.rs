use super::{
    Cadence, Direction, FeatureClock, Fit, Frame, Percentile, Ranking, Window,
    recovery::{Outcome, Recovery},
    screen::{Impulse, Screen, Screening},
};
use crate::{
    domain::Bar,
    strategy::program::{Program, Rule},
};
use serde_json::json;

const JAN: i64 = 1704067200;

fn frame() -> Frame {
    let mut f = FeatureClock::default();
    for i in -100..=0 {
        let close = 100. + (i as f64 / 9.).sin();
        f.push(
            Bar {
                ts: JAN + i * 300,
                open: 100.,
                close,
                high: 101.,
                low: 99.,
                volume: 4.,
                ..Default::default()
            },
            300,
        );
    }
    f.last.unwrap()
}
fn window(cadence: Cadence) -> Window {
    Window {
        cadence,
        months: 2,
        minimum: 2,
    }
}

#[test]
fn direction_uses_only_complete_labels_strictly_before_the_cut() {
    let mut r = Ranking::default();
    let mut d = Direction {
        fit: Fit {
            window: window(Cadence::Latest),
            penalty: 0.5,
        },
        warmup_months: 0,
        horizons_hours: vec![1, 2],
        max_delay_secs: 10,
        max_open_delay_secs: 3,
        discard_month_crossings: false,
    };
    let f = frame();
    assert_eq!(r.sample(&d, &f, JAN, 100., 1).unwrap(), 0.5);
    assert!(r.sample(&d, &f, JAN, 100., 1).is_err());
    r.observe(&d, JAN + 10, JAN as f64, 100., 10).unwrap();
    r.sample(&d, &f, JAN + 10, 101., -1).unwrap();
    r.observe(&d, JAN + 20, JAN as f64 + 10., 101., 10).unwrap();
    for t in [3600, 3610, 7200, 7210] {
        r.observe(&d, JAN + t, (JAN + t - 10) as f64, 101., 10)
            .unwrap();
    }
    r.refresh(&d, JAN + 7210).unwrap();
    assert_eq!(r.status.samples, 1);
    assert!(r.model.is_none());
    let mut copy: Ranking = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
    for state in [&mut r, &mut copy] {
        state.refresh(&d, JAN + 7211).unwrap();
        assert_eq!(state.status.samples, 2);
        assert!(state.model.is_some());
        let updates = state.status.updates;
        state.refresh(&d, JAN + 8000).unwrap();
        assert_eq!(state.status.updates, updates);
        assert!(state.refresh(&d, JAN + 7999).is_err());
    }
    assert_eq!(
        serde_json::to_value(&copy).unwrap(),
        serde_json::to_value(&r).unwrap()
    );
    d.discard_month_crossings = true;
    let boundary = JAN + 31 * 86400;
    let mut r = Ranking::default();
    r.sample(&d, &f, boundary - 3600, 100., 1).unwrap();
    r.observe(&d, boundary - 3590, (boundary - 3600) as f64, 101., 10)
        .unwrap();
    r.observe(&d, boundary, (boundary - 10) as f64, 103., 10)
        .unwrap();
    r.observe(&d, boundary + 3600, (boundary + 3590) as f64, 101., 10)
        .unwrap();
    r.refresh(&d, boundary + 3610).unwrap();
    assert_eq!(r.status.samples, 0);
}

#[test]
fn monthly_and_daily_windows_do_not_see_unclosed_periods() {
    for (mode, next) in [
        (Cadence::Daily, JAN + 86400),
        (Cadence::Monthly, JAN + 31 * 86400),
    ] {
        let cfg = window(mode);
        let mut p = Percentile::default();
        assert_eq!(p.sample(&cfg, JAN, 1.).unwrap(), 0.5);
        assert_eq!(p.sample(&cfg, JAN + 60, 2.).unwrap(), 0.5);
        p.refresh(&cfg, next - 1).unwrap();
        assert_eq!(p.status.samples, 0);
        assert_eq!(p.sample(&cfg, next, 3.).unwrap(), 1.);
        assert_eq!(p.status.samples, 2);
        assert_eq!(p.status.last_matured, JAN + 60);
        assert!(p.sample(&cfg, next, 4.).is_err());
        // On April 10 the monthly window still includes February 1.
        p.refresh(&cfg, JAN + 100 * 86400).unwrap();
        assert_eq!(p.status.samples, usize::from(mode == Cadence::Monthly));
        p.refresh(&cfg, JAN + 130 * 86400).unwrap();
        assert_eq!(p.status.samples, 0);
    }
}
#[test]
fn recovery_groups_positions_and_excludes_unsettled_results() {
    let fit = Fit {
        window: window(Cadence::Latest),
        penalty: 1.,
    };
    let row = |i: i64, g: i64, end: i64| Outcome {
        at: (JAN + i) as f64,
        end: (JAN + end) as f64,
        failed: g == 2,
        group: g,
        inputs: vec![g as f64; 41],
    };
    let rows = vec![row(1, 1, 5), row(2, 1, 5), row(3, 2, 10)];
    let mut r = Recovery::default();
    r.update(&fit, &rows, JAN + 10).unwrap();
    assert_eq!((r.status.samples, r.positions), (2, 1));
    r.update(&fit, &rows, JAN + 11).unwrap();
    assert_eq!((r.status.samples, r.positions), (3, 2));
    let before = r.probability(&rows[2].inputs).unwrap();
    let mut singles = Recovery::default();
    singles.update(&fit, &rows[1..], JAN + 11).unwrap();
    assert!((before - singles.probability(&rows[2].inputs).unwrap()).abs() < 1e-12);
    assert!(r.update(&fit, &rows, JAN + 7).is_err());
}

#[test]
fn stage_assignments_are_simultaneous_then_visible_in_order() {
    let rules: Vec<Rule> = serde_json::from_value(json!([
        {"name":"first","when":"x>0","set":{"a":"b+1","b":"a+2"}},
        {"name":"later","when":"a==1","set":{"b":"a+b"}}
    ]))
    .unwrap();
    let program = Program::compile(&["x"], &["a", "b"], &[], &rules).unwrap();
    let mut state = program.blank();
    assert_eq!(program.evaluate(&[3.], &mut state).unwrap(), [1., 3.]);
    assert_eq!(program.evaluate(&[3.], &mut state).unwrap(), [4., 3.]);
    assert!(Program::compile(&["x"], &["a", "b"], &["X".into()], &rules).is_err());
    assert!(Program::compile(&["x", "a"], &["b"], &[], &rules).is_err());
    assert!(Program::compile(&[], &["a", "b"], &[], &rules).is_err());
}

#[test]
fn a_reversed_pullback_expires_and_cannot_be_executed_twice() {
    let screen: Screen = serde_json::from_value(json!({"rules":[{"name":"test","when":"raw > 0",
        "set":{"side":"-raw","depth":"0.25","wait":"120"}}]}))
    .unwrap();
    let filter = screen.compile("ETH_USDT").unwrap();
    let mut c = Screening::default();
    let pulse = Impulse {
        at: JAN,
        price: 100.,
        raw: 1,
        side: 1,
        frame: frame(),
        rank: None,
        percentile: None,
    };
    c.submit(&filter, pulse, 300, None).unwrap();
    assert!(c.take(JAN, 100.).is_none());
    assert_eq!(c.take(JAN + 1, 101.).unwrap().side, -1);
    assert!(c.take(JAN + 2, 101.).is_none());
    c.submit(
        &filter,
        Impulse {
            at: JAN + 10,
            ..pulse
        },
        300,
        None,
    )
    .unwrap();
    assert!(c.take(JAN + 130, 101.).is_none());
}
