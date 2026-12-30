//! Gap repair is opt-in at research ingestion. Live clocks, order routing,
//! and native quotes never call this module. Each candle is either an intact
//! source bar or a complete aggregation from one venue, never interpolated.
use super::{archive, cache::Cache, date, next_month, quotes};
use crate::{
    domain::{Bar, Instrument},
    exchange::{public::history::gate::archive_only, venue::Venue},
    market::archive::{Aggregation, Replacement},
    workbench::{contracts, replay::check_range, tape},
};
use anyhow::{Context, Result, ensure};
use chrono::{Months, Utc};
use std::ops::Range;

mod aggregate;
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
            let aggregation = match (venue, self.step) {
                (Venue::Binance, 10) => Some(Aggregation::Trades),
                (Venue::Okx, 10) => Some(Aggregation::ActiveSeconds),
                _ => None,
            };
            for row in &extra {
                let from = row.ts - i64::from(self.step);
                if let Some(last) = changes.last_mut()
                    && last.to == from
                    && last.step == self.step
                    && last.exchange == venue.id()
                    && last.aggregation == aggregation
                    && last.symbol == symbol
                {
                    last.to = row.ts;
                    last.rows += 1;
                } else {
                    changes.push(Replacement {
                        target: None,
                        spot: false,
                        aggregation,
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
        let prefer_month = next_month(start)? <= today;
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
        Ok(rows)
    }

    async fn gate(self, cache: &Cache, inst: &Instrument, now: i64) -> Result<Vec<Bar>> {
        let step = self.step;
        let rest_since = (now / i64::from(step) - 9900) * i64::from(step);
        let mut rows = self
            .archived(now, |lo, hi, monthly| archive(inst, step, lo, hi, monthly))
            .await?;
        let mut recent = Vec::new();
        for gap in self.gaps(&rows)? {
            let lo = gap.start.max(rest_since);
            if lo < gap.end {
                recent.extend(quotes::replay(inst, step, lo, gap.end).await?);
            }
        }
        self.merge(&mut rows, recent, None)?;
        self.recover_month(cache, inst, now, &mut rows).await?;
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
        if matches!(step, 10 | 60) {
            self.recover_prints(&mut rows, now, |at| async move {
                super::cache::verified_prints(cache, inst, step, at, at + 300).await
            })
            .await?;
        }
        Ok(rows)
    }

    // Verify a complete monthly gzip once, even for many disjoint gaps.
    // Do not turn each old close into a request to the 180-day REST API.
    async fn recover_month(
        self,
        cache: &Cache,
        inst: &Instrument,
        now: i64,
        rows: &mut Vec<Bar>,
    ) -> Result<()> {
        let mut old = self
            .gaps(rows)?
            .into_iter()
            .filter(|gap| archive_only(gap.start / 300 * 300 - 60, now));
        if let Some(first) = old.next() {
            let end = old.next_back().map_or(first.end, |last| last.end);
            let prints = cache.gate_trades(inst, self.step, first.start, end).await;
            let bars = available(prints.map(|v| v.into_iter().map(|(bar, _)| bar).collect()))?;
            self.merge(rows, bars, None)?;
        }
        Ok(())
    }

    // A missing edge has no pair of neighbouring bars for short_gaps.
    // Validate the entire five-minute group against Gate, then insert only
    // the missing closes. Never page through millions of trades for a lost day.
    async fn recover_prints<F: Future<Output = Result<Vec<(Bar, f64)>>> + Send>(
        self,
        rows: &mut Vec<Bar>,
        now: i64,
        mut load: impl FnMut(i64) -> F + Send,
    ) -> Result<()> {
        let mut groups = std::collections::BTreeSet::new();
        for gap in self.gaps(rows)? {
            if gap.end - gap.start > 300 {
                continue;
            }
            for at in (gap.start / 300 * 300..gap.end).step_by(300) {
                if at + 300 <= now && groups.len() < 2 && !archive_only(at - 60, now) {
                    groups.insert(at);
                }
            }
            if groups.len() == 2 {
                break;
            }
        }
        let mut extra = Vec::new();
        for at in groups {
            let response = tokio::time::timeout(std::time::Duration::from_secs(25), load(at)).await;
            let block = match response {
                Ok(Ok(data)) => data,
                Ok(Err(e)) if quotes::missing(&e) || quotes::temporary(&e) => continue,
                Ok(Err(e))
                    if e.downcast_ref::<crate::market::collector::Throttled>()
                        .is_some()
                        || e.downcast_ref::<reqwest::Error>()
                            .is_some_and(|e| e.status().is_some()) =>
                {
                    return Err(e);
                }
                // A disagreement or incomplete trade window is not evidence.
                // The gap stays open for the documented research fallback.
                _ => continue,
            };
            if block.len() != 300 / self.step as usize
                || block
                    .iter()
                    .enumerate()
                    .any(|(i, (b, _))| b.ts != at + (i as i64 + 1) * i64::from(self.step))
            {
                continue;
            }
            for (mut bar, _) in block {
                if bar.ts > self.start && bar.ts <= self.end {
                    if bar.volume == 0. {
                        bar.liquidity_lots = Some(0);
                    }
                    extra.push(bar);
                }
            }
        }
        self.merge(rows, extra, None)
    }

    // Bitget's archival endpoint may publish a partial bar under its final
    // timestamp. Only use it for older data. The short trailing range goes
    // through the same coalesced close reader used by the execution clock.
    fn archived_until(self, now: i64) -> i64 {
        let step = i64::from(self.step);
        ((now - 120).div_euclid(step) * step).clamp(self.start, self.end)
    }

    async fn native(self, cache: &Cache, inst: &Instrument, now: i64) -> Result<Vec<Bar>> {
        let Self { start, end, step } = self;
        match inst.exchange.as_str() {
            "gate" => self.gate(cache, inst, now).await,
            "bitget" if step >= 60 && end > now - 120 => {
                let mut cursor = self.archived_until(now);
                let mut rows = quotes::replay(inst, step, start, cursor).await?;
                while cursor < end {
                    rows.push(quotes::closed(inst, step, cursor).await?);
                    cursor += i64::from(step);
                }
                Ok(rows)
            }
            "binance" if step == 10 => {
                let mut rows = vec![];
                let mut from = start;
                while from < end && (from / DAY + 1) * DAY <= now {
                    let to = end.min((from / DAY + 1) * DAY);
                    rows.extend(available(
                        aggregate::missing(
                            cache,
                            inst,
                            Window {
                                start: from,
                                end: to,
                                step,
                            },
                        )
                        .await,
                    )?);
                    from = to;
                }
                Ok(rows)
            }
            // No native sub-minute archive. Leave a real gap and let the
            // configured history policy decide whether a donor is allowed.
            "bitget" if step == 10 => Ok(vec![]),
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
                    let seconds = quotes::replay(inst, 1, at, stop).await?;
                    rows.extend(okx_tens(seconds, at, stop));
                    at = stop;
                }
                Ok(rows)
            }
            _ => quotes::replay(inst, step, start, end).await,
        }
    }
}

// In a confirmed second with no trades the exchange can repeat the
// previous price. Keep the slot for continuity but exclude it from the
// first trade and extremes, exactly as for an empty Gate print bucket.
fn okx_tens(mut seconds: Vec<Bar>, start: i64, end: i64) -> Vec<Bar> {
    for bar in &mut seconds {
        if bar.volume == 0. {
            bar.liquidity_lots = Some(0);
        }
    }
    tape::aggregate(seconds, 1, 10, start, end)
}

#[derive(Debug)]
pub(crate) struct HistoryGap;
impl std::fmt::Display for HistoryGap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("公开历史未覆盖完整区间")
    }
}
impl std::error::Error for HistoryGap {}

async fn repair<F: Future<Output = Result<Vec<Bar>>> + Send>(
    policy: &crate::market::sources::Backfill,
    inst: &Instrument,
    window: Window,
    mut rows: Vec<Bar>,
    mut load: impl FnMut(Venue, Window) -> F + Send,
) -> Result<(Vec<Bar>, Vec<Replacement>)> {
    let mut changes = Vec::new();
    let mut tried = vec![inst.exchange.clone()];
    let sources = policy.candidates(&inst.exchange, window.step);
    let mut days = aggregate::Days::default();
    for (round, &venue) in sources.iter().enumerate() {
        let mut gaps = window.gaps(&rows)?;
        if gaps.is_empty() {
            break;
        }
        let archive = venue == Venue::Binance && window.step == 10;
        let fast = policy.automatic() && round == 0;
        if archive {
            gaps = days.plan(gaps, fast, Utc::now().timestamp());
            if gaps.is_empty() {
                continue;
            }
        }
        let mut extra = Vec::new();
        let mut status = venue.id().to_owned();
        for gap in gaps {
            let part = Window {
                start: gap.start,
                end: gap.end,
                ..window
            };
            let request = load(venue, part);
            let response = if archive {
                days.read(part, fast, request).await
            } else {
                request.await
            };
            match response {
                Ok(data) => {
                    part.gaps(&data)?;
                    extra.extend(data);
                }
                Err(e) => {
                    if status == venue.id() {
                        status.push_str("（请求失败）");
                    }
                    if !quotes::missing(&e) && !quotes::temporary(&e) {
                        break;
                    }
                }
            }
        }
        if !tried.contains(&status) {
            tried.push(status);
        }
        window.merge(&mut rows, extra, Some((venue, &inst.symbol, &mut changes)))?;
    }
    if let Some(gap) = window.gaps(&rows)?.first() {
        let advise = if sources.is_empty() {
            "该周期未启用可用的备用交易所，请在策略的数据输入中设置跨平台补齐，或缩短回测区间。"
        } else if window.step == 10 {
            "请使用同期完整的 10 秒归档，或改用 1 分钟采样重新回测。"
        } else {
            "请导入完整的同周期历史行情。"
        };
        return Err(anyhow::Error::new(HistoryGap).context(format!(
            "{} 仍缺少 {} 至 {} UTC 的 {} 秒 K 线（结束时刻不含）。已检查 {}。{}",
            inst.symbol,
            date(gap.start)?.format("%F %T"),
            date(gap.end)?.format("%F %T"),
            window.step,
            tried.join("、"),
            advise
        )));
    }
    check_range(&rows, window.step, window.start, window.end)?;
    changes.sort_unstable_by_key(|r| r.from);
    Ok((rows, changes))
}

/// Read only closed spot candles of the requested pair. The calibrated
/// model can need months older than Gate's retained five-minute REST data.
async fn spot_window(inst: &Instrument, venue: Venue, w: Window) -> Result<Vec<Bar>> {
    use crate::exchange::public::Feed;
    let mut market = inst.clone();
    market.exchange = venue.id().into();
    let feed = Feed::new(&market, 300)?;
    let now = Utc::now().timestamp();
    let rest = (now / 300 - 9900) * 300;
    let mut rows = vec![];
    let mut cursor = w.start;
    while venue == Venue::Gate && cursor < rest && cursor < w.end {
        let end = next_month(cursor)?.min(rest).min(w.end);
        let part = Window {
            start: cursor,
            end,
            step: 300,
        };
        let older = part
            .archived(now, |lo, hi, monthly| {
                super::gate_file(&market, 300, lo, hi, monthly, true)
            })
            .await?;
        rows.extend(older);
        cursor = end;
    }
    let mut failed = 0;
    while cursor < w.end {
        let stop = (cursor + feed.page_size().min(900) * 300).min(w.end);
        let read = || quotes::window(feed.spot_url(cursor, stop), stop);
        let result = match quotes::historical_page(read).await {
            Ok(body) => feed.spot_bars(&body, cursor, stop),
            Err(e) => Err(e),
        };
        if result.as_ref().is_err_and(quotes::temporary) {
            failed += 1;
            if failed == 2 {
                break;
            }
        } else {
            failed = 0;
        }
        rows.extend(available(result)?);
        cursor = stop;
    }
    w.gaps(&rows)?;
    Ok(rows)
}

pub(super) async fn spot_bars(
    policy: &crate::market::sources::Backfill,
    inst: &Instrument,
    start: i64,
    end: i64,
) -> Result<(Vec<Bar>, Vec<Replacement>)> {
    let window = Window {
        start,
        end,
        step: 300,
    };
    let native = spot_window(inst, inst.exchange.parse()?, window).await?;
    let (bars, mut changes) = repair(policy, inst, window, native, |v, w| spot_window(inst, v, w))
        .await
        .context("历史现货价格未补齐")?;
    for r in &mut changes {
        r.spot = true;
    }
    Ok((bars, changes))
}

/// For cached cross-venue spans, check the same official monthly sources
/// as a new request. The caller promotes only previously substituted bars.
pub(super) async fn published_gate(
    cache: &Cache,
    inst: &Instrument,
    step: u32,
    start: i64,
    end: i64,
    spot: bool,
) -> Result<Vec<Bar>> {
    let mut rows = available(super::gate_file(inst, step, start, end, true, spot).await)?;
    let now = Utc::now().timestamp();
    if !spot && archive_only(start / 300 * 300 - 60, now) {
        Window { start, end, step }
            .recover_month(cache, inst, now, &mut rows)
            .await?;
    }
    Ok(rows)
}

pub(super) async fn research_bars(
    cache: &super::cache::Cache,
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
            .native(cache, inst, now)
            .await
            .with_context(|| format!("{} {} 公开历史读取失败", inst.exchange, inst.symbol))?;
        let (data, segments) = repair(
            &cache.backfill,
            inst,
            part,
            native,
            |venue, window| async move {
                if venue == Venue::Binance && window.step == 10 {
                    return aggregate::missing(cache, inst, window).await;
                }
                let provider = contracts::instrument(venue, &inst.symbol).await?;
                window.native(cache, &provider, now).await
            },
        )
        .await?;
        rows.extend(data);
        changes.extend(segments);
        cursor = stop;
    }
    Ok(rows)
}
