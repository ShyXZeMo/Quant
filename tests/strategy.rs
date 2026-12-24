use quantxzemo::{
    domain::{Bar, decode},
    strategy::{Indicator, Library, Pane},
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Golden {
    indicators: Vec<Indicator>,
    values: BTreeMap<String, Vec<Option<f64>>>,
}

#[test]
fn legacy_values_and_previews_are_causal() {
    let golden: Golden = decode(include_bytes!("fixtures/legacy-series.json")).unwrap();
    let library = Library::compile(&golden.indicators).unwrap();
    assert_eq!(library.warmup(), 192);
    let mut state = library.tracker();
    for i in 0..400 {
        let o = 2000. + ((i * 7) % 29) as f64 * 0.27;
        let c = o + (((i * 17) % 13) as f64 - 6.) * 0.11;
        let bar = Bar {
            ts: (i + 1) * 900,
            open: o,
            high: o.max(c) + 0.18,
            low: o.min(c) - 0.31,
            close: c,
            volume: (i * 7) as f64,
            ..Bar::default()
        };
        let preview = state.sample(&library, bar, false).to_vec();
        state.sample(
            &library,
            Bar {
                close: 5000.,
                high: 5000.,
                ..bar
            },
            false,
        );
        let confirmed = state.sample(&library, bar, true);
        assert_eq!(confirmed, preview, "preview altered history at {i}");
        for (name, values) in &golden.values {
            let idx = library.slot(name).unwrap();
            match (confirmed[idx], values[i as usize]) {
                (Some(a), Some(b)) => assert!((a - b).abs() < 1e-7, "{name} bar {i}: {a} vs {b}"),
                (a, b) => assert_eq!(a, b, "{name} bar {i}"),
            }
        }
    }
}

fn def(id: &str, expr: &str) -> Indicator {
    Indicator {
        id: id.into(),
        name: id.into(),
        expression: expr.into(),
        pane: Pane::Separate,
    }
}

#[test]
fn common_subexpressions_and_forward_references() {
    let p = Library::compile(&[
        def("fast", "EMA(mid,4)"),
        def("mid", "(H+L)/2"),
        def("also", "ema((high+low)/2,4)"),
    ])
    .unwrap();
    assert_eq!(p.warmup(), 4);
    assert_eq!(p.slot("FAST").unwrap(), p.slot("also").unwrap());
    assert_eq!(p.len(), 6);
}

#[test]
fn bad_formulas_fail_at_compile_time() {
    for bad in [
        "__import__('os')",
        "A.B.C",
        "EMA(c,-5)",
        "IF(1,2)",
        "STC(7,8,5,0.1)",
        "UTCROSS(1,2)",
        "ATR(0)",
        "REF(C,-1)",
        "0<close<100",
        "1e500",
        "unknown",
        "1.2.3",
        "1 + ",
        "HULL(600)",
        "c ** 2",
        "1==",
        "fut.close",
    ] {
        assert!(Library::compile(&[def("bad", bad)]).is_err(), "{bad}");
    }
    assert!(Library::compile(&[def("aa", "bb"), def("bb", "aa")]).is_err());
    assert!(Library::compile(&[def("aa", "1"), def("Aa", "2")]).is_err());
}
