//! A principal fixes the strategy's size grid for the lifetime of a run.
//! Quotes and receipts always use the exchange grid. Neither a deposit nor
//! PnL may change the unit of an outstanding order or a historic receipt.
use super::Policy;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotionalLimit {
    Fixed,
    Scaled,
    None,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LotRounding {
    Exact,
    Down,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    pub base_usdt: f64,
    pub rounding: LotRounding,
    pub notional: NotionalLimit,
    pub scale_budget: bool,
    pub scale_targets: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Sizing {
    pub factor: f64,
    pub cap: Option<f64>,
    pub budget: f64,
    pub target_factor: f64,
}

impl Policy {
    pub(crate) fn sizing(&self) -> Result<Sizing> {
        let a = &self.allocation;
        let c = &self.context;
        let mut size = Sizing {
            factor: 1.,
            cap: Some(c.cap),
            budget: a.budget,
            target_factor: 1.,
        };
        if let Some(module) = a.principal {
            ensure!(
                (1e-8..=1e12).contains(&module.base_usdt),
                "等比例开仓的基准本金无效"
            );
            let ratio = self.costs.simulation.capital / module.base_usdt;
            ensure!(
                (1e-8..=1e12).contains(&ratio),
                "分配本金和基准本金的倍数超出范围"
            );
            let integral = (ratio - ratio.round()).abs() <= ratio * 8. * f64::EPSILON;
            ensure!(
                integral || module.rounding == LotRounding::Down,
                "精确等比需要分配本金为基准本金的整数倍，请调整本金或选用向下取整"
            );
            let k = if integral { ratio.round() } else { ratio };
            size.factor = k;
            if module.scale_budget {
                size.budget *= k;
            }
            if module.scale_targets {
                size.target_factor = k;
            }
            size.cap = match module.notional {
                NotionalLimit::Fixed => Some(c.cap),
                NotionalLimit::Scaled => Some(c.cap * k),
                NotionalLimit::None => {
                    ensure!(
                        c.cap == 0.,
                        "不设固定名义上限时请将名义上限设为 0，或明确选择保留上限"
                    );
                    None
                }
            };
            ensure!(
                (1e-8..=1e12).contains(&size.budget)
                    && (c.lot_size * k).is_finite()
                    && c.lot_size * k > 0.
                    && [self.protection.pilot_net, self.protection.added_net]
                        .into_iter()
                        .all(|v| (0.0..=1e12).contains(&(v * size.target_factor))),
                "等比换算后的风险预算、每批数量或保护净额超出范围"
            );
        }
        ensure!(
            size.cap
                .is_none_or(|v| (1e-8..=1e12).contains(&v) && v / c.lot_size < 1e18)
                && (0.0..=1e12).contains(&c.cap),
            "请检查行情周期、杠杆和名义金额上限"
        );
        Ok(size)
    }
}

impl Sizing {
    /// Convert complete strategy units to real contract lots. Never round
    /// risk up to one contract. Entries below the grid are skipped.
    pub fn lots(self, units: i64) -> i64 {
        if self.factor == 1. {
            return units;
        }
        (units as f64 * self.factor).floor() as i64
    }
    pub fn units(self, lots: i64) -> i64 {
        if self.factor == 1. {
            return lots;
        }
        (lots as f64 / self.factor).floor() as i64
    }
    pub fn allows(self, value: f64) -> bool {
        value.is_finite() && self.cap.is_none_or(|cap| value <= cap + 1e-6)
    }
    /// Mirror a *cumulative* reference release, retaining the original
    /// integer order of operations. At the last event sweep any odd lots
    /// left by an exchange partial fill or fractional scaling.
    pub fn release(self, bought: i64, units: i64, total: i64) -> i64 {
        if units == total {
            return bought;
        }
        if self.factor.fract() != 0. {
            // Non-integral batches have already lost fractions at entry.
            // Use confirmed lots for reductions instead of rounding twice.
            return (i128::from(bought) * i128::from(units) / i128::from(total)) as i64;
        }
        let batches = self.units(bought);
        let n = (i128::from(units) * i128::from(batches) / i128::from(total)) as i64;
        self.lots(n).min(bought)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy::layers::Profile;
    use crate::workbench::{calibrated::overrides, replay::Settings};

    fn fixture() -> Profile {
        serde_json::from_str(include_str!("../../../tests/fixtures/calibrated.json")).unwrap()
    }
    fn module() -> Principal {
        Principal {
            base_usdt: 10.,
            rounding: LotRounding::Exact,
            notional: NotionalLimit::None,
            scale_budget: true,
            scale_targets: true,
        }
    }

    #[test]
    fn opt_in_only_and_no_silent_removal_of_limits() {
        let mut p = fixture();
        let c = &mut p.execution_modules;
        let original = c.sizing().unwrap();
        assert_eq!(
            (
                original.factor,
                original.cap,
                original.budget,
                original.target_factor
            ),
            (1., Some(1200.), 600., 1.)
        );
        assert!(
            serde_json::to_value(&c.allocation)
                .unwrap()
                .get("principal")
                .is_none()
        );
        c.context.cap = 0.;
        assert!(c.sizing().is_err());
        c.allocation.principal = Some(module());
        c.allocation.budget = 3.;
        let k = c.sizing().unwrap();
        assert_eq!(
            (k.factor, k.cap, k.budget, k.target_factor),
            (100., None, 300., 100.)
        );
        assert!(k.allows(180_001.) && !k.allows(f64::INFINITY));
        assert_eq!(k.lots(13), 1300);
        assert_eq!(k.release(901, 4, 10), 300);
        assert_eq!(k.release(901, 10, 10), 901);
        c.context.cap = 1800.;
        assert!(c.sizing().is_err());
        c.allocation.principal = Some(Principal {
            notional: NotionalLimit::Scaled,
            ..module()
        });
        let scaled = c.sizing().unwrap();
        assert_eq!(scaled.cap, Some(180_000.));
        assert!(!scaled.allows(180_001.) && scaled.allows(180_000.));
        c.allocation.principal = Some(Principal {
            notional: NotionalLimit::Fixed,
            scale_budget: false,
            scale_targets: false,
            ..module()
        });
        let fixed = c.sizing().unwrap();
        assert_eq!(
            (fixed.cap, fixed.budget, fixed.target_factor),
            (Some(1800.), 3., 1.)
        );
        c.context.cap = 0.;
        assert!(c.sizing().is_err());
    }

    #[test]
    fn account_override_resolves_amount_first_and_never_relaxes_the_strategy_limit() {
        let mut p = fixture();
        p.execution_modules.context.cap = 1800.;
        p.execution_modules.allocation.principal = Some(Principal {
            notional: NotionalLimit::Scaled,
            ..module()
        });
        let limits = |n| Settings {
            initial_usdt: Some(100.),
            max_notional_usdt: Some(n),
            ..Default::default()
        };
        for n in [0., 18001., -1.] {
            assert!(overrides(&mut p.clone(), &limits(n)).is_err());
        }
        let mut x = p.clone();
        overrides(&mut x, &limits(6000.)).unwrap();
        let k = x.execution_modules.sizing().unwrap();
        assert_eq!((k.factor, k.cap), (10., Some(6000.)));
        p.execution_modules.context.cap = 0.;
        p.execution_modules.allocation.principal = Some(module());
        overrides(&mut p, &limits(0.)).unwrap();
        assert_eq!(p.execution_modules.sizing().unwrap().cap, None);
        overrides(&mut p, &limits(100.)).unwrap();
        assert_eq!(p.execution_modules.sizing().unwrap().cap, Some(100.));
    }

    #[test]
    fn invalid_or_fractional_capital_never_increases_the_lot_count() {
        let mut c = fixture().execution_modules;
        c.context.cap = 0.;
        for n in [0., -10., f64::INFINITY, f64::NAN] {
            c.allocation.principal = Some(Principal {
                base_usdt: n,
                ..module()
            });
            assert!(c.sizing().is_err());
        }
        c.allocation.principal = Some(module());
        c.costs.simulation.capital = 13.;
        assert!(c.sizing().is_err());
        c.allocation.principal = Some(Principal {
            rounding: LotRounding::Down,
            ..module()
        });
        for cents in [
            1, 7, 95, 211, 380, 1001, 1220, 1675, 2946, 6011, 9732, 172300,
        ] {
            c.costs.simulation.capital = cents as f64 / 100.;
            let s = c.sizing().unwrap();
            for units in 1..100 {
                let lots = s.lots(units);
                assert!(lots * 1000 <= units * cents);
                assert!(lots >= 0);
                let mut previous = 0;
                for n in 1..=13 {
                    let closed = s.release(lots, n, 13);
                    assert!(closed >= previous && closed <= lots);
                    previous = closed;
                }
                assert_eq!(previous, lots);
            }
        }
    }
}
