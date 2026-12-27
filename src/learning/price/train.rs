//! Deterministic public-market model. The labels are fixed-horizon price
//! changes, never account outcomes or an imported strategy's admissions.
//! Every label is settled before its partition boundary. All calibration
//! scores use the very same portable predictor as the trading engine.
use super::{Ensemble, Features, Missing, Prices, Tree};
use crate::learning::linear::{Example, Regression};
use anyhow::{Context, Result, ensure};

pub(crate) const VERSION: &str = "public-price-v1";
const DAY: i64 = 86400;
pub(crate) const LOOKBACK: i64 = 26 * DAY;
const CALIBRATION: i64 = 5 * DAY;
const TARGETS: usize = 6;

struct Observation {
    time: i64,
    x: Features,
    y: [f64; TARGETS],
}

fn observations(prices: &Prices<'_>, start: i64, cut: i64) -> Result<Vec<Observation>> {
    let a = prices.asset;
    let begin = a.partition_point(|b| b[0] <= start as f64);
    let end = a.partition_point(|b| b[0] <= cut as f64);
    let n = ((cut - start) / 300) as usize;
    for bars in [a, prices.reference, prices.spot] {
        let left = bars.partition_point(|b| b[0] <= start as f64);
        let slice = bars.get(left..left + n).context("模型预热行情不足")?;
        ensure!(
            slice
                .iter()
                .enumerate()
                .all(|(i, b)| b[0] == (start + (i as i64 + 1) * 300) as f64
                    && b[1..].iter().all(|x| x.is_finite() && *x > 0.)),
            "模型训练行情不连续"
        );
    }
    let mut rows = Vec::new();
    for i in (begin + 288..end - 289).step_by(3) {
        let at = a[i][0] as i64;
        let x = prices.features(at, 0);
        let scale = f64::from(*x.get("rel1440_sigma").context("训练行情缺少波动率")?).max(0.1);
        let price = a[i][4];
        let change = |k: usize| (100. * (a[i + k][4] / price).ln() / scale).clamp(-5., 5.);
        let (near, mid, far, day) = (change(12), change(48), change(144), change(288));
        let (hi, lo) = super::range(&a[i + 1..=i + 288]);
        let span = (100. * (hi / lo).ln() / scale).clamp(0., 10.);
        let trend = day.abs() / span.max(0.01);
        rows.push(Observation {
            time: at,
            x,
            y: [near, mid, far, day, span, trend],
        });
    }
    Ok(rows)
}

// Squared-error boosting with shrinkage and a fixed minimum leaf size.
// Reuse each feature's order across prediction horizons and boosting rounds.
fn trees(y: Vec<f64>, order: &[Vec<(f32, usize)>]) -> Vec<Tree> {
    let n = y.len();
    let intercept = y.iter().sum::<f64>() / n as f64;
    let mut result = vec![Tree::Leaf(intercept)];
    let mut residual: Vec<_> = y.into_iter().map(|v| v - intercept).collect();
    let leaf = (n / 24).max(20);
    for _ in 0..24 {
        let total = residual.iter().sum::<f64>();
        let mut best = 0.;
        let mut decision = None;
        for (col, sorted) in order.iter().enumerate() {
            let mut left = 0.;
            for (i, pair) in sorted.windows(2).enumerate() {
                left += residual[pair[0].1];
                let split = i + 1;
                if split < leaf || n - split < leaf || pair[0].0 == pair[1].0 {
                    continue;
                }
                let right = total - left;
                let l = left / (split as f64 + 16.);
                let r = right / ((n - split) as f64 + 16.);
                let gain = left * l + right * r - total * total / (n as f64 + 16.);
                if gain > best {
                    best = gain;
                    decision = Some((col, split, 0.12 * l, 0.12 * r));
                }
            }
        }
        let Some((col, split, left, right)) = decision else {
            break;
        };
        for (i, &(_, row)) in order[col].iter().enumerate() {
            residual[row] -= if i < split { left } else { right };
        }
        let threshold = f64::from(order[col][split - 1].0);
        result.push(Tree::Split(
            col,
            threshold,
            Missing::NaN,
            split * 2 >= n,
            Box::new(Tree::Leaf(left)),
            Box::new(Tree::Leaf(right)),
        ));
    }
    result
}

pub(crate) fn fit(prices: &Prices<'_>, cut: i64) -> Result<(Ensemble, usize, usize)> {
    fit_range(prices, cut.saturating_sub(LOOKBACK), cut)
}

/// For a historical estimate only. Never skip a gap *inside* the
/// training sample or reduce the minimum counts of settled labels.
pub(crate) fn fit_history(prices: &Prices<'_>, start: i64, cut: i64) -> Result<Ensemble> {
    ensure!(
        start % 300 == 0 && (18 * DAY..=LOOKBACK).contains(&cut.saturating_sub(start)),
        "历史模型连续样本不足"
    );
    Ok(fit_range(prices, start, cut)?.0)
}
fn fit_range(prices: &Prices<'_>, start: i64, cut: i64) -> Result<(Ensemble, usize, usize)> {
    ensure!(
        cut > LOOKBACK && cut % 300 == 0,
        "生效时间必须对齐 5 分钟收盘"
    );
    // Five-minute features are available over the whole common window on
    // every supported venue. Never switch data sources for missing columns.
    let rows = observations(
        &Prices {
            minute: &[],
            ..*prices
        },
        start,
        cut,
    )?;
    let threshold = cut - CALIBRATION;
    let training = &rows[..rows.partition_point(|r| r.time + DAY < threshold)];
    let calibration = &rows[rows.partition_point(|r| r.time < threshold)..];
    ensure!(
        training.len() >= 1000 && calibration.len() >= 240,
        "历史行情不足以独立训练和校准"
    );
    let columns: Vec<_> = training[0]
        .x
        .keys()
        .filter(|k| {
            training
                .iter()
                .all(|r| r.x.get(*k).is_some_and(|v| v.is_finite()))
        })
        .cloned()
        .collect();
    ensure!(columns.len() >= 12, "训练特征不足");
    let matrix = training
        .iter()
        .map(|r| {
            columns
                .iter()
                .map(|k| f64::from(r.x[k]))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut linear = (
        Vec::new(),
        Vec::new(),
        vec![[0.; TARGETS]; columns.len()],
        [0.; TARGETS],
    );
    for k in 0..TARGETS {
        let examples: Vec<_> = training
            .iter()
            .zip(&matrix)
            .map(|(row, x)| Example {
                values: x,
                outcome: row.y[k],
                weight: 1.,
            })
            .collect();
        let ridge = Regression::fit(&examples, false, 0.4)?;
        if k == 0 {
            linear.0 = ridge.center.iter().map(|&v| v as f32).collect();
            linear.1 = ridge.scale.iter().map(|&v| v as f32).collect();
        }
        for (coef, v) in linear.2.iter_mut().zip(ridge.coefficients) {
            coef[k] = v;
        }
        linear.3[k] = ridge.intercept;
    }
    let order: Vec<_> = columns
        .iter()
        .map(|k| {
            let mut v: Vec<_> = training
                .iter()
                .enumerate()
                .map(|(i, r)| (r.x[k], i))
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v
        })
        .collect();
    let groups = [0, 1, 3, 4, 5].map(|k| trees(training.iter().map(|r| r.y[k]).collect(), &order));
    let mut model = Ensemble {
        cut,
        fit_last: (training.last().unwrap().time + DAY) as f64,
        cal_end: (calibration.last().unwrap().time + DAY) as f64,
        columns,
        linear,
        trees: groups,
        ridge_cal: Default::default(),
        tree_cal: Default::default(),
    };
    for sample in calibration {
        let [ridge, tree] = model.predict(&sample.x)?;
        for i in 0..TARGETS {
            model.ridge_cal[i].push(ridge[i]);
            model.tree_cal[i].push(tree[i]);
        }
    }
    for column in model.ridge_cal.iter_mut().chain(&mut model.tree_cal) {
        column.sort_by(f64::total_cmp);
    }
    model.validate()?;
    Ok((model, training.len(), calibration.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_fit_never_sees_a_future_price_or_unsettled_label() -> Result<()> {
        let cut = 1_800_000_000;
        let data: Vec<_> = (1..=LOOKBACK / 300 + 3)
            .map(|i| {
                let x = 120. + (i as f64 / 31.).sin() * 3. + (i as f64 / 123.).cos();
                [
                    (cut - LOOKBACK + i * 300) as f64,
                    x,
                    x + 1.,
                    x - 1.,
                    x + 0.4,
                ]
            })
            .collect();
        let fit_model = |data: &[[f64; 5]]| {
            fit(
                &Prices {
                    asset: data,
                    reference: data,
                    spot: data,
                    minute: &[],
                },
                cut,
            )
        };
        let with_gap = &data[8 * DAY as usize / 300..];
        let chart = Prices {
            asset: with_gap,
            reference: with_gap,
            spot: with_gap,
            minute: &[],
        };
        assert!(fit_model(with_gap).is_err());
        assert!(fit_history(&chart, cut - 17 * DAY, cut).is_err());
        let projected = fit_history(&chart, cut - 18 * DAY, cut)?;
        assert!(projected.fit_last < (cut - CALIBRATION) as f64 && projected.cal_end < cut as f64);
        let (m, n, k) = fit_model(&data)?;
        assert!(m.fit_last < (cut - CALIBRATION) as f64 && m.cal_end < cut as f64);
        assert!(n > k && m.trees.iter().any(|group| group.len() > 1));
        let features = Prices {
            asset: &data,
            reference: &data,
            spot: &data,
            minute: &[],
        }
        .features(cut, 0);
        assert!(m.score(cut - 1, 1, &features).is_err());
        let json = serde_json::to_vec(&m)?;
        let restored: Ensemble = crate::domain::decode(&json)?;
        assert!((restored.score(cut, 1, &features)? - m.score(cut, 1, &features)?).abs() < 1e-9);
        let mut modified = data;
        for r in &mut modified[LOOKBACK as usize / 300 - 1..] {
            r[4] *= 10.;
        }
        assert_eq!(json, serde_json::to_vec(&fit_model(&modified)?.0)?);
        modified.remove(640);
        assert!(fit_model(&modified).is_err());
        Ok(())
    }
}
