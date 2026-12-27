//! The repair lane can read verified public trades for a missing archive
//! interval. It never serves an order, a live learner or a research report.
use super::{Bar, Cache, Instrument, Replayed, Result, ensure, feed};
use crate::{market::policy::MarkClock, workbench::history};

pub(super) struct Observations {
    pub seconds: u32,
    pub bars: Vec<Bar>,
    pub openings: Option<Vec<f64>>,
    pub evidence: Vec<Replayed>,
}

impl Observations {
    // The public trade check uses whole five-minute buckets. Only the
    // requested closed samples and their original opening times are replayed.
    pub(super) fn clip(&mut self, start: i64, end: i64) -> Result<()> {
        let first = self.bars.partition_point(|b| b.ts <= start);
        let after = self.bars.partition_point(|b| b.ts <= end);
        ensure!(
            after > first
                && self.bars[first].ts == start + i64::from(self.seconds)
                && self.bars[after - 1].ts == end,
            "补算行情未覆盖预览区间"
        );
        if let Some(times) = &mut self.openings {
            ensure!(times.len() == self.bars.len(), "补算首价时间不完整");
            times.truncate(after);
            times.drain(..first);
        }
        self.bars.truncate(after);
        self.bars.drain(..first);
        self.evidence.retain_mut(|r| {
            r.start = r.start.max(start);
            r.end = r.end.min(end);
            r.start < r.end
        });
        Ok(())
    }
}

fn describe(
    rows: Vec<(Bar, Option<f64>)>,
    seconds: u32,
    now: i64,
    venue: &str,
) -> Result<Observations> {
    let step = i64::from(seconds);
    let count = rows.len();
    let mut evidence: Vec<Replayed> = vec![];
    let mut bars = Vec::with_capacity(count);
    let mut openings = Vec::with_capacity(count);
    let mut last = None;
    for (bar, observed) in rows {
        let start = bar.ts - step;
        ensure!(last.is_none_or(|v| v == start), "归档补算未连续收盘");
        last = Some(bar.ts);
        let prints = observed.is_some();
        let first = observed.unwrap_or(if bar.volume == 0. && bar.high == bar.low {
            bar.ts as f64
        } else {
            start as f64
        });
        bars.push(bar);
        openings.push(first);
        let marks = super::historical::mark_clock(venue, seconds, start, bar.ts, now)
            .map_or(seconds, MarkClock::widest);
        if let Some(previous) = evidence.last_mut()
            && previous.prints == prints
            && previous.marks == marks
        {
            previous.end = bar.ts;
        } else {
            evidence.push(Replayed {
                start,
                end: bar.ts,
                seconds,
                marks,
                prints,
            });
        }
    }
    ensure!(count > 0, "缺少历史成交");
    Ok(Observations {
        seconds,
        bars,
        openings: Some(openings),
        evidence,
    })
}

async fn gate(
    cache: &Cache,
    inst: &Instrument,
    step: u32,
    start: i64,
    end: i64,
    now: i64,
) -> Result<Vec<(Bar, Option<f64>)>> {
    if matches!(step, 10 | 60) {
        match history::range(inst, step, start, end).await {
            Ok(rows) if !rows.is_empty() => {
                return cache.chart_archive(inst, step, start, end, rows).await;
            }
            Ok(_) => {}
            Err(e)
                if start < now - 9900 * i64::from(step)
                    && e.downcast_ref::<reqwest::Error>().and_then(|x| x.status())
                        == Some(reqwest::StatusCode::NOT_FOUND) => {}
            Err(e) => return Err(e),
        }
    }
    // No archive at all: use the longest cached prefix, or fetch one hour.
    Ok(cache
        .chart_prints(inst, step, start, end)
        .await?
        .into_iter()
        .map(|(b, first)| (b, Some(first)))
        .collect())
}

pub(super) async fn candles(
    cache: &Cache,
    inst: &Instrument,
    requested: u32,
    start: i64,
    end: i64,
    now: i64,
) -> Result<Observations> {
    let is_gate = inst.exchange == "gate";
    let seconds = if is_gate || feed::native(&inst.exchange, requested) {
        requested
    } else {
        60
    };
    let native = if matches!(seconds, 10 | 60 | 300) {
        cache.native(inst, seconds, start, end).await?
    } else {
        None
    };
    let bars = match native {
        Some(native) => native,
        None if is_gate && seconds < 300 => {
            let rows = gate(cache, inst, seconds, start, end, now).await?;
            return describe(rows, seconds, now, &inst.exchange);
        }
        None => feed::chart_range(cache, inst, seconds, start, end).await?,
    };
    describe(
        bars.into_iter().map(|b| (b, None)).collect(),
        seconds,
        now,
        &inst.exchange,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_windows_retain_their_own_provenance_and_skip_empty_openings() -> Result<()> {
        let base = 1_800_000_000;
        let mut rows = vec![];
        for i in 1..=90 {
            let t = base + i * 10;
            let sample = Bar {
                ts: t,
                open: 100.,
                high: 100.,
                low: 100.,
                close: 100.,
                volume: if i == 10 { 0. } else { 1. },
                ..Default::default()
            };
            rows.push((sample, (31..=60).contains(&i).then_some(t as f64 - 9.5)));
        }
        let mut out = describe(rows, 10, base + 12 * 86400, "gate")?;
        let spans: Vec<_> = out
            .evidence
            .iter()
            .map(|v| (v.start - base, v.end - base, v.prints, v.marks))
            .collect();
        assert_eq!(
            spans,
            vec![
                (0, 300, false, 300),
                (300, 600, true, 300),
                (600, 900, false, 300)
            ]
        );
        let times = out.openings.as_ref().unwrap();
        assert_eq!(times[9], (base + 100) as f64);
        assert_eq!(times[30], base as f64 + 300.5);
        out.clip(base + 290, base + 570)?;
        assert_eq!(out.bars.len(), 28);
        assert_eq!(out.bars.last().unwrap().ts, base + 570);
        assert_eq!(out.openings.as_ref().unwrap()[1], base as f64 + 300.5);
        assert_eq!(out.evidence.len(), 2);
        assert_eq!(out.evidence[0].start, base + 290);
        assert_eq!(out.evidence[1].end, base + 570);
        assert!(out.clip(base + 570, base + 610).is_err());
        Ok(())
    }
}
