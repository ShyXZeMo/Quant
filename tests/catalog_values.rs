//! Independent batch calculations for the public factor names. A compiler can
//! round-trip a syntactically valid but numerically wrong catalog just as well.
use quantxzemo::{
    domain::Bar, market::OpenInterest, strategy::Library, workbench::catalog::Catalog,
};

fn mean(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len() as f64
}

fn smooth(xs: &[f64], n: usize, alpha: f64) -> Vec<f64> {
    let mut out = vec![mean(&xs[..n])];
    for x in &xs[n..] {
        let previous = *out.last().unwrap();
        out.push((1. - alpha) * previous + alpha * x);
    }
    out
}

fn tail<T>(xs: &[T], n: usize) -> &[T] {
    &xs[xs.len() - n..]
}

fn last(xs: &[f64]) -> f64 {
    *xs.last().unwrap()
}

fn bars() -> Vec<Bar> {
    (1..=213)
        .map(|i: i64| {
            let open = 70. + ((i * 37) % 43) as f64 * 0.25;
            let close = open + ((i * 13) % 17) as f64 * 0.25 - 2.;
            Bar {
                ts: i * 900,
                open,
                close,
                high: open.max(close) + (i % 5) as f64,
                low: open.min(close) - (i % 7) as f64,
                volume: 200. + ((i * i) % 53) as f64,
                ..Default::default()
            }
        })
        .collect()
}

#[test]
fn price_volume_and_oi_match_batch_values_after_window_evictions() -> anyhow::Result<()> {
    let lib = Library::compile(&Catalog::default().indicator_catalog)?;
    let bars = bars();
    let oi: Vec<_> = bars
        .iter()
        .flat_map(|b| {
            [300, 0].map(|delay| OpenInterest {
                ts: b.ts - delay,
                value: b.volume + delay as f64,
                visible_at: None,
            })
        })
        .collect();
    let mut tracker = lib.tracker();
    for (i, &bar) in bars.iter().enumerate() {
        let values = tracker.sample_with_interest(&lib, bar, &oi, true);
        let get = |id| values[lib.slot(id).unwrap()];
        if i < 19 {
            for id in ["ma20", "cci20", "vwma20", "vwap20", "price_z20", "dc_mid20"] {
                assert_eq!(get(id), None, "{i} {id}");
            }
        }
        if i < 16 {
            assert_eq!(get("oi_roc16"), None);
            assert_eq!(get("oi_up16"), None);
        }
        if i < 19 {
            continue;
        }
        let window = &bars[i - 19..=i];
        let closes: Vec<_> = window.iter().map(|b| b.close).collect();
        let tp: Vec<_> = window
            .iter()
            .map(|b| (b.high + b.low + b.close) / 3.)
            .collect();
        let mid = mean(&closes);
        let sigma = (closes.iter().map(|x| (x - mid).powi(2)).sum::<f64>() / 20.).sqrt();
        let avg_tp = mean(&tp);
        let dev = tp.iter().map(|x| (x - avg_tp).abs()).sum::<f64>() / 20.;
        let weighted = |xs: &[f64]| {
            xs.iter()
                .zip(window)
                .map(|(x, b)| x * b.volume)
                .sum::<f64>()
                / window.iter().map(|b| b.volume).sum::<f64>()
        };
        let mut up = 0.;
        let mut down = 0.;
        for j in 6..20 {
            let cash = tp[j] * window[j].volume;
            if tp[j] > tp[j - 1] {
                up += cash;
            }
            if tp[j] < tp[j - 1] {
                down += cash;
            }
        }
        let low = window.iter().map(|b| b.low).reduce(f64::min).unwrap();
        let high = window.iter().map(|b| b.high).reduce(f64::max).unwrap();
        let count = tail(window, 17)
            .windows(2)
            .filter(|w| w[1].volume > w[0].volume)
            .count();
        for (id, value) in [
            ("ma20", mid),
            ("bb_lower", mid - 2. * sigma),
            ("bb_upper", mid + 2. * sigma),
            ("cci20", (last(&tp) - avg_tp) / (0.015 * dev)),
            ("vwma20", weighted(&closes)),
            ("vwap20", weighted(&tp)),
            ("mfi14", 100. * up / (up + down)),
            ("price_z20", (bar.close - mid) / sigma),
            ("dc_mid20", (low + high) / 2.),
            ("roc12", 100. * (bar.close / bars[i - 12].close - 1.)),
            ("mom10", bar.close - bars[i - 10].close),
            ("bias20", 100. * (bar.close / mid - 1.)),
            ("oi_qty", bar.volume),
            ("oi_lag5", bar.volume + 300.),
            ("oi_up16", count as f64),
            ("oi_roc16", 100. * (bar.volume / bars[i - 16].volume - 1.)),
        ] {
            let actual = get(id).unwrap_or_else(|| panic!("{id} unavailable on sample {i}"));
            assert!(
                (actual - value).abs() < 1e-8,
                "{i} {id} {actual} != {value}"
            );
        }
    }
    Ok(())
}

#[test]
fn wilder_and_exponential_factors_use_the_documented_mean_seed() -> anyhow::Result<()> {
    let lib = Library::compile(&Catalog::default().indicator_catalog)?;
    let bars = bars();
    let mut tracker = lib.tracker();
    let mut tr = Vec::new();
    let mut plus = Vec::new();
    let mut minus = Vec::new();
    let mut gains = Vec::new();
    let mut losses = Vec::new();
    let mut closes = Vec::new();
    let mut obv = 0.;
    for (i, &b) in bars.iter().enumerate() {
        let yesterday = bars[i.saturating_sub(1)];
        let values = tracker.sample(&lib, b, true);
        closes.push(b.close);
        tr.push(b.high.max(yesterday.close) - b.low.min(yesterday.close));
        if i > 0 {
            let up = b.high - yesterday.high;
            let down = yesterday.low - b.low;
            plus.push(if up > down { up.max(0.) } else { 0. });
            minus.push(if down > up { down.max(0.) } else { 0. });
            let change = b.close - yesterday.close;
            gains.push(change.max(0.));
            losses.push((-change).max(0.));
            if change != 0. {
                obv += change.signum() * b.volume;
            }
        }
        let get = |id| values[lib.slot(id).unwrap()];
        for (id, first) in [
            ("atr14", 13),
            ("rsi14", 14),
            ("di_plus14", 14),
            ("adx14", 27),
            ("macd_line", 25),
            ("macd_signal", 33),
            ("dema20", 38),
            ("tema20", 57),
            ("atr_rank96", 108),
        ] {
            assert_eq!(get(id).is_some(), i >= first, "{i} {id}");
        }
        if i < 108 {
            continue;
        }
        let wilder = |xs: &[f64]| smooth(xs, 14, 1. / 14.);
        let atr = wilder(&tr);
        let pos = wilder(&plus);
        let neg = wilder(&minus);
        let dx: Vec<_> = pos
            .iter()
            .zip(&neg)
            .map(|(p, n)| 100. * (p - n).abs() / (p + n))
            .collect();
        let gain = last(&wilder(&gains));
        let loss = last(&wilder(&losses));
        let ema = |xs: &[f64], n: usize| smooth(xs, n, 2. / (n + 1) as f64);
        let fast = ema(&closes, 12);
        let slow = ema(&closes, 26);
        let macd: Vec<_> = tail(&fast, slow.len())
            .iter()
            .zip(&slow)
            .map(|(a, b)| a - b)
            .collect();
        let a = ema(&closes, 20);
        let b = ema(&a, 20);
        let c = ema(&b, 20);
        let atr10 = last(&smooth(&tr, 10, 0.1));
        for (id, value) in [
            ("atr14", last(&atr)),
            ("di_plus14", 100. * last(&pos) / last(&atr)),
            ("di_minus14", 100. * last(&neg) / last(&atr)),
            ("adx14", last(&wilder(&dx))),
            ("rsi14", 100. * gain / (gain + loss)),
            ("macd_line", last(&macd)),
            ("macd_hist", 2. * (last(&macd) - last(&ema(&macd, 9)))),
            ("dema20", 2. * last(&a) - last(&b)),
            ("tema20", 3. * (last(&a) - last(&b)) + last(&c)),
            ("kc_high20", last(&a) + 2. * atr10),
            ("kc_low20", last(&a) - 2. * atr10),
            ("obv_line", obv),
        ] {
            let actual = get(id).unwrap_or_else(|| panic!("{id} unavailable on sample {i}"));
            assert!(
                (actual - value).abs() < 1e-8,
                "{i} {id} {actual} != {value}"
            );
        }
    }
    Ok(())
}
