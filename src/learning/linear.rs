//! Small regularized models. Work in f64, keep observations in timestamp order.
//! No external interpreter, global numerical state or platform-specific BLAS.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

struct Symmetric {
    columns: usize,
    lower: Vec<f64>,
    rhs: Vec<f64>,
}
impl Symmetric {
    fn new(n: usize) -> Self {
        Self {
            columns: n,
            lower: vec![0.; n * n],
            rhs: vec![0.; n],
        }
    }

    fn row(&mut self, x: &[f64], scale: f64, response: f64) {
        for (i, (col, entry)) in self
            .lower
            .chunks_exact_mut(self.columns)
            .zip(&mut self.rhs)
            .enumerate()
        {
            let y = scale * x[i];
            *entry += response * x[i];
            for (v, w) in col[..=i].iter_mut().zip(x) {
                *v += y * w;
            }
        }
    }

    /// Cholesky solve for a positive definite normal/Hessian matrix.
    fn solve(mut self, lambda: f64, intercept: Option<&[f64]>) -> Result<Vec<f64>> {
        let n = self.columns;
        let a = &mut self.lower;
        let x = &mut self.rhs;
        for i in 0..n {
            let reg = if i == 0 && intercept.is_some() {
                1e-5
            } else {
                lambda
            };
            if let Some(beta) = intercept {
                x[i] += reg * beta[i];
            }
            a[i * n + i] += reg;
            for j in 0..=i {
                let r = a[i * n + j] - dot(&a[i * n..i * n + j], &a[j * n..j * n + j]);
                a[i * n + j] = if i == j {
                    ensure!(
                        r.is_finite() && r > 0.,
                        "校准矩阵不可解，请检查样本或正则化参数"
                    );
                    r.sqrt()
                } else {
                    r / a[j * n + j]
                };
            }
            x[i] = (x[i] - dot(&a[i * n..i * n + i], &x[..i])) / a[i * n + i];
        }
        for i in (0..n).rev() {
            for j in i + 1..n {
                x[i] -= a[j * n + i] * x[j];
            }
            x[i] /= a[i * n + i];
        }
        ensure!(x.iter().all(|v| v.is_finite()), "校准系数无效");
        Ok(self.rhs)
    }
}

pub struct Example<'a> {
    pub values: &'a [f64],
    pub outcome: f64,
    pub weight: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Regression {
    pub center: Vec<f64>,
    pub scale: Vec<f64>,
    pub coefficients: Vec<f64>,
    pub intercept: f64,
}

impl Regression {
    pub fn fit(rows: &[Example], logit: bool, penalty: f64) -> Result<Self> {
        ensure!(
            !rows.is_empty() && penalty.is_finite() && penalty > 0.,
            "样本或正则化系数为空"
        );
        let n = rows[0].values.len();
        ensure!(
            (1..=128).contains(&n)
                && rows.iter().all(|r| r.values.len() == n
                    && r.weight.is_finite()
                    && r.weight > 0.
                    && r.values.iter().all(|x| x.is_finite())
                    && r.outcome.is_finite()
                    && (!logit || (0.0..=1.).contains(&r.outcome))),
            "校准特征或目标无效"
        );
        let w = rows.iter().map(|r| r.weight).sum::<f64>();
        let mut center = vec![0.; n];
        for r in rows {
            for (s, x) in center.iter_mut().zip(r.values) {
                *s += r.weight * x;
            }
        }
        for x in &mut center {
            *x /= w;
        }
        let mut scale = vec![0.; n];
        for r in rows {
            for ((s, x), m) in scale.iter_mut().zip(r.values).zip(&center) {
                *s += r.weight * (x - m).powi(2);
            }
        }
        for x in &mut scale {
            *x = (*x / w).sqrt().max(if logit { 1e-7 } else { 1e-4 });
        }
        let width = n + usize::from(logit);
        let mut z = Vec::with_capacity(width * rows.len());
        for r in rows {
            if logit {
                z.push(1.);
            }
            z.extend((0..n).map(|i| ((r.values[i] - center[i]) / scale[i]).clamp(-4., 4.)));
        }
        let (coefficients, intercept) = if logit {
            let mut beta = vec![0.; width];
            for _ in 0..10 {
                let mut h = Symmetric::new(width);
                for (r, x) in rows.iter().zip(z.chunks_exact(width)) {
                    let p = logistic(dot(x, &beta));
                    h.row(x, r.weight * p * (1. - p), r.weight * (p - r.outcome));
                }
                let update = h.solve(w * penalty, Some(&beta))?;
                for (v, du) in beta.iter_mut().zip(&update) {
                    *v -= du;
                }
                if update.iter().all(|du| du.abs() < 1e-7) {
                    break;
                }
            }
            (beta[1..].to_vec(), beta[0])
        } else {
            let y = rows.iter().map(|r| r.weight * r.outcome).sum::<f64>() / w;
            let mut h = Symmetric::new(n);
            for (r, x) in rows.iter().zip(z.chunks_exact(n)) {
                h.row(x, r.weight, r.weight * (r.outcome - y));
            }
            (h.solve(w * penalty, None)?, y)
        };
        Ok(Self {
            center,
            scale,
            coefficients,
            intercept,
        })
    }

    pub fn score(&self, x: &[f64]) -> f64 {
        self.intercept
            + x.iter()
                .zip(&self.center)
                .zip(&self.scale)
                .zip(&self.coefficients)
                .map(|(((x, m), s), b)| ((x - m) / s).clamp(-4., 4.) * b)
                .sum::<f64>()
    }
    pub fn probability(&self, x: &[f64]) -> f64 {
        logistic(self.score(x))
    }
}

fn logistic(x: f64) -> f64 {
    1. / (1. + (-x).exp())
}

pub fn lower_rank(sorted: &[f64], v: f64) -> f64 {
    if sorted.is_empty() {
        return 0.5;
    }
    sorted.partition_point(|x| *x < v) as f64 / sorted.len() as f64
}
