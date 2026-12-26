//! Adapt a growing teaching position to exactly-once execution events.
use super::super::{Cursor, Impulse, Projection, Signals, Sink};
use crate::engine::layered::stream::Edge;
use anyhow::{Result, ensure};

#[derive(Default)]
pub(super) struct Changes {
    pub ready: bool,
    price: bool,
    observed: [Option<(i64, usize)>; 2],
    output: Vec<Edge>,
    pub recent: Signals,
}
impl Changes {
    pub fn seed(c: &Cursor, price: bool, recent: Signals) -> Self {
        let mut observed = [None; 2];
        for p in c.references() {
            observed[usize::from(p.order.side < 0)] = Some((p.order.pulse.at, p.releases.len()));
        }
        Self {
            ready: true,
            price,
            recent,
            observed,
            output: vec![],
        }
    }
    pub fn take(&mut self) -> Vec<Edge> {
        std::mem::take(&mut self.output)
    }
}
impl Sink for Changes {
    fn signal(&mut self, s: &Impulse) {
        self.recent.signal(s);
    }
    fn changed(&mut self, p: &Projection) -> Result<()> {
        let id = p.order.pulse.at;
        let leg = usize::from(p.order.side < 0);
        let seen = match self.observed[leg] {
            Some((key, seen)) => {
                ensure!(key == id && seen <= p.releases.len(), "参照时钟发生跳变");
                seen
            }
            None => {
                let mut r = crate::engine::layered::path::Reference::from(p);
                if !self.price {
                    r.entry.features.remove("score");
                }
                self.output.push(Edge::Admit(r));
                0
            }
        };
        for item in &p.releases[seen..] {
            self.output.push(Edge::Release {
                id,
                at: item.at,
                cumulative: item.cumulative,
            });
        }
        self.observed[leg] = Some((id, p.releases.len()));
        Ok(())
    }
    fn decision(&mut self, p: Projection) -> Result<()> {
        self.changed(&p)?;
        self.observed[usize::from(p.order.side < 0)] = None;
        Ok(())
    }
}
