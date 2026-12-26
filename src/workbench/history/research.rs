//! Gap repair is opt-in at research ingestion. Live clocks, order routing,
//! and native quotes never call this module. Each candle is either an intact
//! source bar or a complete aggregation from one venue, never interpolated.
use super::{archive, date, next_month, quotes};
use crate::{
    domain::{Bar, Instrument},
    exchange::venue::Venue,
    market::archive::Replacement,
    workbench::{contracts, replay::check_range, tape},
};
use anyhow::{Context, Result, ensure};
use chrono::{Months, Utc};
use std::ops::Range;

#[cfg(test)]
mod tests;

const DAY: i64 = 86400;

fn available(result: Result<Vec<Bar>>) -> Result<Vec<Bar>> {
    match result {
        Err(e) if quotes::missing(&e) || quotes::temporary(&e) => Ok(vec![]),
        other => other,
    }
}

/// Window offsets use open times; the underlying bars carry close times.
#[derive(Clone, Copy)]
struct Window {
    start: i64,
    end: i64,
    step: u32,
}

impl Window {
    fn gaps(self, rows: &[Bar]) -> Result<Vec<Range<i64>>> {
        let mut out = Vec::new();
        let mut cursor = self.start;
        for bar in rows {
            bar.validate(self.step)?;
            let open = bar.ts - i64::from(self.step);
            ensure!(
                open >= cursor && bar.ts <= self.end,
                "行情时间重复、倒序或越界"
            );
            if open > cursor {
                out.push(cursor..open);
            }
            cursor = bar.ts;
        }
        if cursor < self.end {
            out.push(cursor..self.end);
        }
        Ok(out)
    }

    /// Fill only the holes left by the previous source. Placing the source
    /// timestamp on each span also records gaps *inside* partial REST pages.
    fn merge(
        self,
        rows: &mut Vec<Bar>,
        mut extra: Vec<Bar>,
        origin: Option<(Venue, &str, &mut Vec<Replacement>)>,
    ) -> Result<()> {
        extra.sort_unstable_by_key(|r| r.ts);
        self.gaps(&extra)?;
        let mut i = 0;
        extra.retain(|b| {
            while i < rows.len() && rows[i].ts < b.ts {
                i += 1;
            }
            i == rows.len() || rows[i].ts != b.ts
        });
        if let Some((venue, symbol, changes)) = origin {
            for row in &extra {
                let from = row.ts - i64::from(self.step);
                if let Some(last) = changes.last_mut()
                    && last.to == from
                    && last.step == self.step
                    && last.exchange == venue.id()
                    && last.symbol == symbol
                {
                    last.to = row.ts;
                    last.rows += 1;
                } else {
                    changes.push(Replacement {
                        exchange: venue.id().into(),
                        symbol: symbol.into(),
                        from,
                        to: row.ts,
                        step: self.step,
                        rows: 1,
                    });
                }
            }
        }
        if !extra.is_empty() {
            rows.extend(extra);
            rows.sort_unstable_by_key(|b| b.ts);
        }
        Ok(())
    }

    // Fetch an older month at most once. Daily files repair incomplete months
    // and the current month. A missing day must not discard the other days.
    async fn archived<F: Future<Output = Result<Vec<Bar>>> + Send>(
        self,
        now: i64,
        mut load: impl FnMut(i64, i64, bool) -> F + Send,
    ) -> Result<Vec<Bar>> {
        let Self { start, end, step } = self;
        let t = i64::from(step);
        let today = now / DAY * DAY;
        let rest_since = (now / t - 9900) * t;
        let past_month = next_month(start)? <= today;
        let prefer_month = past_month && end - start > 4 * DAY;
        let mut rows = Vec::new();
        if prefer_month {
            let month = available(load(start, end, true).await)?;
            self.merge(&mut rows, month, None)?;
        }
        let mut daily = Vec::new();
        let mut last_day = None;
        let mut failures = 0;
        'gaps: for gap in self.gaps(&rows)? {
            let mut day = gap.start / DAY * DAY;
            while day < gap.end && day < today && day < rest_since {
                if last_day != Some(day) {
                    let open = day.max(start);
                    let close = (day + DAY).min(end);
                    let result = load(open, close, false).await;
                    // One host can be unreachable for the whole month. Do not wait
                    // through two network deadlines for every day of that outage.
                    if result.as_ref().is_err_and(quotes::temporary) {
                        failures += 1;
                        if failures >= 2 {
                            break 'gaps;
                        }
                    } else {
                        failures = 0;
                    }
                    daily.extend(available(result)?);
                    last_day = Some(day);
                }
                day += DAY;
            }
        }
        self.merge(&mut rows, daily, None)?;
        if past_month && !prefer_month && self.gaps(&rows)?.iter().any(|g| g.start < rest_since) {
            let month = available(load(start, end, true).await)?;
            self.merge(&mut rows, month, None)?;
        }
        Ok(rows)
    }

    async fn gate(self, inst: &Instrument, now: i64) -> Result<Vec<Bar>> {
        let step = self.step;
        let rest_since = (now / i64::from(step) - 9900) * i64::from(step);
        let mut rows = self
            .archived(now, |lo, hi, monthly| archive(inst, step, lo, hi, monthly))
            .await?;
        let mut recent = Vec::new();
        for gap in self.gaps(&rows)? {
            let lo = gap.start.max(rest_since);
            if lo < gap.end {
                recent.extend(quotes::historical(inst, step, lo, gap.end).await?);
            }
        }
        self.merge(&mut rows, recent, None)?;
        if step == 10 && rows.len() as i64 != (self.end - self.start) / 10 {
            // Prefer real same-market prints before cross-market estimates.
            // Failure leaves the original gap for the regular fallback policy.
            if let Err(error) = super::confirmed::short_gaps(inst, &mut rows).await
                && !quotes::temporary(&error)
                && !quotes::missing(&error)
            {
                return Err(error);
            }
        }
        Ok(rows)
    }

    // Bitget's archival endpoint may publish a partial bar under its final
    // timestamp. Only use it for older data. The short trailing range goes
    // through the same coalesced close reader used by the execution clock.
    fn archived_until(self, now: i64) -> i64 {
        let step = i64::from(self.step);
        ((now - 120).div_euclid(step) * step).clamp(self.start, self.end)
    }

    async fn native(self, inst: &Instrument, now: i64) -> Result<Vec<Bar>> {
        let Self { start, end, step } = self;
        match inst.exchange.as_str() {
            "gate" => self.gate(inst, now).await,
            "bitget" if step >= 60 && end > now - 120 => {
                let mut cursor = self.archived_until(now);
                let mut rows = quotes::historical(inst, step, start, cursor).await?;
                while cursor < end {
                    rows.push(quotes::closed(inst, step, cursor).await?);
                    cursor += i64::from(step);
                }
                Ok(rows)
            }
            "okx" if step == 10 => {
                // OKX offers confirmed 1s candles for the recent three months.
                // Aggregate exactly ten consecutive closes, without carry-forward.
                let earliest = date(now)?
                    .checked_sub_months(Months::new(3))
                    .context("日期越界")?
                    .timestamp();
                let mut at = start.max((earliest + 9) / 10 * 10);
                let mut rows = Vec::new();
                while at < end {
                    let stop = (at + DAY).min(end);
                    let seconds = quotes::historical(inst, 1, at, stop).await?;
                    rows.extend(tape::aggregate(seconds, 1, 10, at, stop));
                    at = stop;
                }
                Ok(rows)
            }
            _ => quotes::historical(inst, step, start, end).await,
        }
    }
}

async fn repair<F: Future<Output = Result<Vec<Bar>>> + Send>(
    inst: &Instrument,
    window: Window,
    mut rows: Vec<Bar>,
    mut load: impl FnMut(Venue, Window) -> F + Send,
) -> Result<(Vec<Bar>, Vec<Replacement>)> {
    let mut changes = Vec::new();
    let mut tried = vec![inst.exchange.clone()];
    for venue in [Venue::Binance, Venue::Okx, Venue::Bitget, Venue::Gate] {
        if venue.id() == inst.exchange || (window.step == 10 && venue != Venue::Okx) {
            continue;
        }
        let gaps = window.gaps(&rows)?;
        if gaps.is_empty() {
            break;
        }
        let mut extra = Vec::new();
        let mut status = venue.id().to_owned();
        for gap in gaps {
            let part = Window {
                start: gap.start,
                end: gap.end,
                ..window
            };
            match load(venue, part).await {
                Ok(data) => {
                    part.gaps(&data)?;
                    extra.extend(data);
                }
                Err(_) => {
                    status.push_str("（请求失败）");
                    break;
                }
            }
        }
        tried.push(status);
        window.merge(&mut rows, extra, Some((venue, &inst.symbol, &mut changes)))?;
    }
    if let Some(gap) = window.gaps(&rows)?.first() {
        let advise = if window.step == 10 {
            "请使用同期完整的 10 秒归档，或改用 1 分钟采样重新回测。"
        } else {
            "请导入完整的同周期历史行情。"
        };
        anyhow::bail!(
            "{} 仍缺少 {} 至 {} UTC 的 {} 秒 K 线（结束时刻不含）。已检查 {}。{}",
            inst.symbol,
            date(gap.start)?.format("%F %T"),
            date(gap.end)?.format("%F %T"),
            window.step,
            tried.join("、"),
            advise
        );
    }
    check_range(&rows, window.step, window.start, window.end)?;
    changes.sort_unstable_by_key(|r| r.from);
    Ok((rows, changes))
}

pub(crate) async fn research_bars(
    inst: &Instrument,
    step: u32,
    start: i64,
    end: i64,
    changes: &mut Vec<Replacement>,
) -> Result<Vec<Bar>> {
    let now = Utc::now().timestamp();
    ensure!(
        quotes::symbol_ok(&inst.symbol)
            && [10, 60, 300].contains(&step)
            && start >= 1_514_764_800
            && start <= end
            && end <= now
            && start % i64::from(step) == 0
            && end % i64::from(step) == 0,
        "请选择已收盘的完整合约行情区间"
    );
    let mut rows = Vec::new();
    let mut cursor = start;
    // Monthly requests keep source limits and temporary memory independent of
    // the research horizon. Source::freeze streams these pieces into Parquet.
    while cursor < end {
        let stop = next_month(cursor)?.min(end);
        let part = Window {
            start: cursor,
            end: stop,
            step,
        };
        let native = part
            .native(inst, now)
            .await
            .with_context(|| format!("{} {} 公开历史读取失败", inst.exchange, inst.symbol))?;
        let (data, segments) = repair(inst, part, native, |venue, window| async move {
            let provider = contracts::instrument(venue, &inst.symbol).await?;
            window.native(&provider, now).await
        })
        .await?;
        rows.extend(data);
        changes.extend(segments);
        cursor = stop;
    }
    Ok(rows)
}
