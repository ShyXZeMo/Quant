use quantxzemo::{
    domain::Bar,
    market::OpenInterest,
    strategy::{Indicator, Library, Pane, Tracker},
};

fn library(defs: &[(&str, &str)]) -> Library {
    Library::compile(
        &defs
            .iter()
            .map(|&(id, expression)| Indicator {
                id: id.to_owned(),
                name: id.to_owned(),
                expression: expression.to_owned(),
                pane: Pane::Separate,
            })
            .collect::<Vec<_>>(),
    )
    .unwrap()
}
fn candle(ts: i64, close: f64) -> Bar {
    Bar {
        ts,
        close,
        open: close,
        high: close + 1.,
        low: close - 1.,
        ..Bar::default()
    }
}

#[test]
fn preview_and_restart_preserve_state_and_clocked_statistics() {
    let lib = library(&[
        ("prior", "PRIOR_QUANTILE(C, C%2==0, 4, .5)"),
        ("median4", "MEDIAN(c,4)"),
        ("rank4", "PERCENTRANK(c,4)"),
        ("q75", "QUANTILE(c,4,.75)"),
        ("total", "REC(-1,SELF+C)"),
        ("income", "REC(0,SELF+total)"),
        ("rising", "COUNT(C>C[1],3)"),
        ("trend", "RUNLEN(C>3)"),
        ("back", "BARSSINCE(C==2)"),
        ("held", "VALUEWHEN(C<4,C)"),
        ("maths", "(-2^2+2^3^2==508) && !(1!=1) || 0"),
        ("utc", "HOUR(86400)+MINUTE(60)+WEEKDAY(0)"),
        ("missing", "ISNA(1/0)+NZ(LN(-1),2)+NZ(CLAMP(2,4,1),3)"),
    ]);
    let mut t = lib.tracker();
    let mut sum = -1.;
    let mut accumulated = 0.;
    for (i, c) in [2., 4., 2., 7., 50., 5., 6., 9.].into_iter().enumerate() {
        let ts = 900 * (i as i64 + 1);
        let preview = t.sample(&lib, candle(ts, c), false).to_vec();
        t.sample(&lib, candle(ts, 500.), false);
        let v = t.sample(&lib, candle(ts, c), true);
        assert_eq!(v, preview);
        let get = |name| v[lib.slot(name).unwrap()];
        sum += c;
        accumulated += sum;
        assert_eq!(get("total"), Some(sum));
        assert_eq!(get("income"), Some(accumulated));
        assert_eq!(get("maths"), Some(1.));
        assert_eq!(get("utc"), Some(5.));
        assert_eq!(get("missing"), Some(6.));
        assert_eq!(
            get("prior"),
            [
                None,
                None,
                None,
                None,
                Some(2.),
                Some(4.),
                Some(26.),
                Some(28.)
            ][i]
        );
        if i == 3 {
            assert_eq!(get("median4"), Some(3.));
            assert_eq!(get("q75"), Some(4.75));
            assert_eq!(get("rank4"), Some(100.));
            assert_eq!(get("rising"), Some(2.));
        }
        if i == 7 {
            assert_eq!(get("held"), Some(2.));
            assert_eq!(get("back"), Some(5.));
            assert_eq!(get("trend"), Some(5.));
        }
        t = serde_json::from_slice::<Tracker>(&serde_json::to_vec(&t).unwrap()).unwrap();
    }
}

#[test]
fn open_interest_is_exact_and_must_have_been_published() {
    let o = |ts, value, visible_at| OpenInterest {
        ts,
        value,
        visible_at,
    };
    let rows = [
        o(300, 1., None),
        o(600, 2., Some(901)),
        o(900, 3., Some(910)),
        o(1500, 5., None),
    ];
    OpenInterest::validate(&rows).unwrap();
    for invalid in [
        vec![rows[0], rows[0]],
        vec![rows[2], rows[1]],
        vec![o(100, 2., None)],
        vec![o(300, -1., None)],
        vec![o(300, f64::NAN, None)],
        vec![o(600, 1., Some(599))],
    ] {
        assert!(OpenInterest::validate(&invalid).is_err());
    }
    let lib = library(&[
        ("now_qty", "OPEN_INTEREST"),
        ("prior_qty", "OI_AT(300)"),
        ("pair", "SUM(OI,2)"),
        ("p", "PRIOR_QUANTILE(OI,1,2,.9)"),
    ]);
    let mut t = lib.tracker();
    for (ts, a, b) in [
        (300, Some(1.), None),
        (600, None, Some(1.)),
        (900, None, None),
        (1200, None, Some(3.)),
        (1500, Some(5.), None),
    ] {
        let v = t.sample_with_interest(&lib, candle(ts, 100.), &rows, true);
        assert_eq!(v[lib.slot("now_qty").unwrap()], a);
        assert_eq!(v[lib.slot("prior_qty").unwrap()], b);
        assert_eq!(v[lib.slot("pair").unwrap()], None);
        assert_eq!(v[lib.slot("p").unwrap()], None);
    }
    assert_eq!(OpenInterest::at(&rows, 600, 901), Some(2.));
    assert_eq!(OpenInterest::at(&rows, 1200, 1500), None);
}

#[test]
fn utc_reset_and_gap_both_apply_even_across_midnight() {
    let lib = library(&[("fire", "THROTTLE(C>0,86400,1,14400)")]);
    let mut t = lib.tracker();
    for (ts, expected) in [
        (82800, 1.),
        (83700, 0.),
        (86400, 0.),
        (96300, 0.),
        (97200, 1.),
        (151200, 0.),
        (172800, 1.),
    ] {
        for commit in [false, false, true] {
            let v = t.sample(&lib, candle(ts, 10.), commit);
            assert_eq!(v[lib.slot("fire").unwrap()], Some(expected));
        }
        t = serde_json::from_slice(&serde_json::to_vec(&t).unwrap()).unwrap();
    }
}

#[test]
fn no_negative_lags_or_unbounded_recursion() {
    for expr in [
        "c[-1]",
        "c[1.5]",
        "OI_AT(-300)",
        "OI_AT(5)",
        "REC(0,REC(1,SELF))",
        "SELF",
        "THROTTLE(1,0,1,1)",
        "MEDIAN(c,4097)",
        "QUANTILE(c,30,1.1)",
        "PRIOR_QUANTILE(c,1,4096,.5)",
    ] {
        assert!(
            Library::compile(&[Indicator {
                id: "trial".into(),
                name: "测试".into(),
                expression: expr.into(),
                pane: Pane::Separate
            }])
            .is_err(),
            "{expr}"
        );
    }
}
