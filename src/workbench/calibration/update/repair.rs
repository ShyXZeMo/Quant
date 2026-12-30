//! Chart-only replay. Its learner and journal live in a separate directory.
//! The execution bridge never opens them, even when the exchange can no
//! longer provide native-resolution history.
use super::{BUCKET, Batch, Source, State, directions::Replayed, feed};
use crate::{
    domain::{Bar, Instrument},
    workbench::{calibration::historical, history::cache::Cache},
};
use anyhow::{Context, Result, ensure};
const DAY: i64 = 86400;

mod input;
use input::candles;

// The Gate REST clock is bounded by a count of candles. In old chart
// windows use the finest remaining published marks, retaining their real
// close timestamps. No later observation may stand in for the last close.
fn old_mark_step(venue: &str, start: i64, now: i64) -> Option<u32> {
    if venue != "gate" || start >= now - 9900 * 300 {
        return None;
    }
    Some(
        [900, 1800]
            .into_iter()
            .find(|&n| start >= now - 9900 * i64::from(n))
            .unwrap_or(3600),
    )
}

pub(super) fn mark_bounds(start: i64, end: i64, first: u32, last: u32) -> (i64, i64) {
    let closed = |time: i64, step: u32| time / i64::from(step) * i64::from(step);
    (closed(start, first), closed(end, last))
}

async fn chart_marks(
    cache: &Cache,
    inst: &Instrument,
    seconds: u32,
    start: i64,
    end: i64,
    now: i64,
    evidence: &mut [Replayed],
) -> Result<Vec<Bar>> {
    if let Some(step) = old_mark_step(&inst.exchange, start, now) {
        let (first, last) = mark_bounds(start, end, step, step);
        let rows = cache
            .gate_marks(inst, step, first - i64::from(step), last)
            .await?;
        for span in evidence {
            span.marks = step;
        }
        return Ok(rows);
    }
    let clock = historical::mark_clock(&inst.exchange, seconds, start, end, now);
    historical::history_marks(cache, inst, seconds, start, end, clock).await
}

pub(super) async fn collect(
    cache: &Cache,
    src: &Source,
    state: &mut State,
    end: i64,
    now: i64,
    prime: bool,
) -> Result<(Batch, Vec<Replayed>)> {
    let start = state.cursor.last;
    let idx = &src.bundle.index;
    let cfg = idx.refresh.as_ref().context("未启用增量行情")?;
    let left = start / BUCKET * BUCKET;
    let right = (end + BUCKET - 1) / BUCKET * BUCKET;
    ensure!(
        end > start
            && right <= now
            && right - left <= DAY
            && (left == start && right == end
                || idx.venue == "gate"
                    && start % i64::from(idx.interval) == 0
                    && end % i64::from(idx.interval) == 0),
        "补算时段未完整收盘"
    );
    let inst = feed::contract(&idx.symbol, &idx.venue, cfg.trade_volume)?;
    let mut input = candles(cache, &inst, idx.interval, left, right, now).await?;
    let end = end.min(input.bars.last().context("缺少历史成交")?.ts);
    ensure!(end > start, "公开行情未覆盖下一根预览");
    // Keep the prefix until any partial starting minute has been aggregated.
    // The price and indicator loaders independently stop at their last close.
    let (marks, funding, ()) = tokio::try_join!(
        chart_marks(
            cache,
            &inst,
            input.seconds,
            start,
            end,
            now,
            &mut input.evidence
        ),
        Box::pin(historical::funding::history(&inst, start, end)),
        feed::Candles::Chart {
            cache,
            instrument: &inst,
            bars: &input.bars,
            step: input.seconds
        }
        .auxiliary(idx, &src.program, &mut state.market, start, end, prime)
    )?;
    input.clip(start, end)?;
    Ok((
        Batch {
            start,
            bars: input.bars,
            openings: input.openings,
            marks,
            funding,
        },
        input.evidence,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_marks_keep_their_actual_close_and_never_arrive_early() {
        let now = 1_800_000_000;
        let ago = |days| now - days * DAY;
        assert_eq!(old_mark_step("gate", ago(32), now), None);
        assert_eq!(old_mark_step("gate", ago(38), now), Some(900));
        assert_eq!(old_mark_step("gate", ago(110), now), Some(1800));
        assert_eq!(old_mark_step("gate", ago(230), now), Some(3600));
        assert_eq!(old_mark_step("bitget", ago(38), now), None);
        for (a, b, step, left, right) in [
            (300, 600, 900, 0, 0),
            (600, 900, 900, 0, 900),
            (900, 2100, 900, 900, 1800),
            (300, 900, 300, 300, 900),
            (10, 30, 10, 10, 30),
            (290, 320, 1, 290, 320),
        ] {
            assert_eq!(
                mark_bounds(now + a, now + b, step, step),
                (now + left, now + right)
            );
        }
    }
}
