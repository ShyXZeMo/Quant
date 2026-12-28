//! The order inspector displays real public prints, never a synthetic
//! sequence generated from OHLCV. Limit a dense reply to the focused time.
use super::{
    Cache, DOWNLOAD, Result, ensure, history,
    rollup::{Trade, visit},
};
use serde_json::{Value, json};

const LIMIT: usize = 10_000;

struct Focus {
    at: i64,
    radius: i64,
    rows: Vec<Trade>,
    before: Option<u64>,
    after: Option<u64>,
    truncated: bool,
}

impl Focus {
    fn new(at: i64) -> Self {
        Self {
            at,
            radius: 120,
            rows: Vec::new(),
            before: None,
            after: None,
            truncated: false,
        }
    }

    fn push(&mut self, t: Trade) {
        if t.at < (self.at - self.radius) as f64 {
            self.before = Some(self.before.map_or(t.id, |id| id.max(t.id)));
        } else if t.at >= (self.at + self.radius) as f64 {
            self.after = Some(self.after.map_or(t.id, |id| id.min(t.id)));
        } else if self.rows.len() < LIMIT {
            self.rows.push(t);
        } else if self.radius > 1 {
            self.radius = match self.radius {
                120 => 30,
                30 => 5,
                _ => 1,
            };
            for prior in std::mem::take(&mut self.rows) {
                self.push(prior);
            }
            self.push(t);
        } else {
            self.truncated = true;
        }
    }

    fn report(mut self, symbol: &str) -> Value {
        self.rows.sort_unstable_by_key(|t| t.id);
        let verified = self.before.zip(self.after).is_some_and(|(lo, hi)| {
            hi.checked_sub(lo) == Some(self.rows.len() as u64 + 1)
                && self
                    .rows
                    .iter()
                    .enumerate()
                    .all(|(n, t)| t.id == lo + 1 + n as u64)
        });
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|t| {
                (
                    (t.at * 1_000_000.).round() as i64 / 1000,
                    t.price,
                    t.size,
                    t.id.to_string(),
                )
            })
            .collect();
        json!({"exchange":"gate","symbol":symbol,"ts":self.at,"radius":self.radius,
            "rows":rows,"unit":"张","archived":true,"aggregated":false,
            "complete":verified&&!self.truncated&&!rows.is_empty()})
    }
}

impl Cache {
    pub(in crate::workbench) async fn gate_details(
        &self,
        symbol: &str,
        at: i64,
        mut progress: impl FnMut(&str, u64, u64) + Send,
    ) -> Result<Value> {
        ensure!(
            (1_514_764_800..=chrono::Utc::now().timestamp()).contains(&at),
            "无效逐笔时间"
        );
        let mut focus = Focus::new(at);
        let mut start = history::month_start(at - 120)?;
        while start < at + 120 {
            let permit = DOWNLOAD.acquire().await?;
            let (_, updated) = self
                .read_month(
                    permit,
                    symbol,
                    start,
                    &mut progress,
                    move |reader, lo, hi| {
                        visit(reader, lo, hi, |trade, _, _| {
                            focus.push(trade);
                            Ok(())
                        })?;
                        Ok(focus)
                    },
                )
                .await?;
            focus = updated;
            start = history::next_month(start)?;
        }
        Ok(focus.report(symbol))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reverse_order_preserves_direction_and_discloses_gaps() {
        let mut f = Focus::new(1000);
        let print = |id, at, size| Trade {
            id,
            at,
            price: 8.1,
            size,
        };
        for t in [
            print(5, 1120., -5.),
            print(4, 1000.548999, 1.),
            print(3, 999.323, -2.),
            print(2, 879., 3.),
        ] {
            f.push(t)
        }
        let reply = f.report("ETH_USDT");
        assert_eq!(
            reply["rows"],
            json!([[999323, 8.1, -2., "3"], [1000548, 8.1, 1., "4"]])
        );
        assert_eq!(reply["complete"], true);
        let mut f = Focus::new(1000);
        for t in [
            print(5, 1120., -5.),
            print(3, 999.323, -2.),
            print(2, 879., 3.),
        ] {
            f.push(t);
        }
        assert_eq!(f.report("ETH_USDT")["complete"], false);
    }

    #[test]
    fn shrink_dense_windows_before_truncating() {
        let mut f = Focus::new(1000);
        for n in 0..=LIMIT {
            f.push(Trade {
                id: n as u64 + 1,
                at: 900. + n as f64 / 100.,
                price: 2.,
                size: 1.,
            });
        }
        assert_eq!(f.radius, 30);
        assert_eq!(f.rows.len(), 3001);
        for n in 0..=LIMIT {
            f.push(Trade {
                id: n as u64 + LIMIT as u64 + 2,
                at: 1000.,
                price: 3.,
                size: -1.,
            });
        }
        assert_eq!(f.radius, 1);
        assert!(f.truncated);
        assert_eq!(f.rows.len(), LIMIT);
    }
}
