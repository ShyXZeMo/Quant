//! Exact order statistics on a clocked window. An excluded observation
//! still consumes one time slot. An unknown predicate is not a rejection.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub(super) enum Statistic {
    Quantile(u64),
    Prior(u64),
    Rank,
    Median,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(super) struct OrderWindow {
    fifo: VecDeque<Option<f64>>,
    sorted: Vec<f64>,
}

impl OrderWindow {
    fn insert(&mut self, n: usize, x: Option<f64>) {
        if self.fifo.len() == n
            && let Some(Some(old)) = self.fifo.pop_front()
        {
            let i = self.sorted.partition_point(|v| *v < old);
            self.sorted.remove(i);
        }
        self.fifo.push_back(x);
        if let Some(x) = x {
            let i = self.sorted.partition_point(|v| *v < x);
            self.sorted.insert(i, x);
        }
    }
    fn value(&self, stat: Statistic, n: usize, x: f64) -> Option<f64> {
        if self.fifo.len() != n || self.sorted.is_empty() {
            return None;
        }
        let items = &self.sorted;
        let q = match stat {
            Statistic::Rank => {
                return Some(100. * items.partition_point(|&v| v <= x) as f64 / items.len() as f64);
            }
            Statistic::Median => 0.5,
            Statistic::Quantile(bits) | Statistic::Prior(bits) => f64::from_bits(bits),
        };
        let k = (items.len() - 1) as f64 * q;
        let i = k.floor() as usize;
        let j = k.ceil() as usize;
        if i == j {
            Some(items[i])
        } else {
            Some(items[i] + (items[j] - items[i]) * (k - i as f64))
        }
    }
    pub(super) fn step(
        &mut self,
        stat: Statistic,
        n: usize,
        value: Option<f64>,
        include: Option<f64>,
        commit: bool,
    ) -> Option<f64> {
        if include.is_none() || (include != Some(0.) && value.is_none()) {
            if commit {
                self.fifo.clear();
                self.sorted.clear();
            }
            return None;
        }
        let item = if include? != 0. { value } else { None };
        let x = value.unwrap_or(0.);
        if matches!(stat, Statistic::Prior(_)) {
            let result = self.value(stat, n, x);
            if commit {
                self.insert(n, item)
            }
            return result;
        }
        if !commit {
            let mut preview = self.clone();
            preview.insert(n, item);
            return preview.value(stat, n, x);
        }
        self.insert(n, item);
        self.value(stat, n, x)
    }
}

/// Limit *accepted* pulses, independent of exchange fills, account and positions.
/// Floor division gives a deterministic reset at UTC epoch-aligned boundaries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Quota {
    last: Option<i64>,
    used: u32,
}
impl Quota {
    pub(super) fn step(
        &mut self,
        t: i64,
        pulse: Option<f64>,
        bucket: u32,
        limit: u32,
        gap: u32,
        commit: bool,
    ) -> Option<f64> {
        if pulse? == 0. {
            return Some(0.);
        }
        let same = self.last.is_some_and(|last| {
            last.div_euclid(i64::from(bucket)) == t.div_euclid(i64::from(bucket))
        });
        if (same && self.used >= limit)
            || self
                .last
                .is_some_and(|last| t <= last || t - last < i64::from(gap))
        {
            return Some(0.);
        }
        if commit {
            self.last = Some(t);
            self.used = if same { self.used + 1 } else { 1 };
        }
        Some(1.)
    }
}
