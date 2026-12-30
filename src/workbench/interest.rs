//! Public open interest has its own UTC observation clock. It is snapshotted
//! with each job. Backtesting and resuming the snapshot require no network.
pub(super) mod venues;
use super::{
    history::cache::{Cache, interest},
    quotes,
    tape::Source,
};
use crate::{
    config::Job,
    domain::Instrument,
    exchange::venue::{MarketGroup, Venue},
    market::{OpenInterest, sources::Resolved},
    strategy::Library,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt, stream};

pub(super) const STEP: i64 = 300;
const DAY: i64 = 86400;

/// Count internal holes on the published clock, including boundaries
/// between a frozen seed and its incremental updates.
#[derive(Default, Clone, Copy, serde::Serialize)]
pub(crate) struct Coverage {
    pub points: usize,
    pub missing: usize,
    pub first_gap: Option<i64>,
    last: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_at: Option<i64>,
}
impl Coverage {
    /// Derive the missing tail at the snapshot boundary, never from the
    /// wall clock when an old report is opened. A later append can resolve it.
    pub fn through(mut self, until: i64) -> Self {
        let close = until.div_euclid(STEP) * STEP;
        self.pending_at = self.last.filter(|&t| t < close).map(|_| close);
        self
    }

    pub fn observe(&mut self, rows: &[OpenInterest]) {
        for row in rows {
            if let Some(last) = self.last
                && row.ts > last + STEP
            {
                self.first_gap.get_or_insert(last + STEP);
                self.missing += ((row.ts - last) / STEP - 1) as usize;
            }
            self.points += 1;
            self.last = Some(row.ts);
        }
    }
}

/// The explicit Binance daily archive is a complete-grid contract.
pub(super) fn check(venue: Venue, rows: &[OpenInterest], lo: i64, hi: i64, now: i64) -> Result<()> {
    validate_public(venue, rows, lo, hi, now)?;
    let mut t = lo;
    for row in rows {
        ensure!(
            row.ts == t && row.ts <= hi,
            "{} 持仓量中断于 {}，不进行插值或跨所替换",
            venue.id(),
            super::replay::readable(t)
        );
        t += STEP;
    }
    Ok(())
}

// Public APIs occasionally omit an observation inside an otherwise valid
// response. Keep the real timestamps sparse: OI_AT uses an exact lookup and
// returns unknown at those instants. Never extrapolate a missing market tail.
fn validate_public(venue: Venue, rows: &[OpenInterest], lo: i64, hi: i64, now: i64) -> Result<()> {
    OpenInterest::validate(rows)?;
    ensure!(
        rows.first().is_none_or(|r| r.ts >= lo) && rows.last().is_none_or(|r| r.ts <= hi),
        "{} 持仓量超出请求区间",
        venue.id()
    );
    let t = rows.last().map_or(lo, |r| r.ts + STEP);
    if t <= hi {
        // The timestamp of the very last bucket may precede its publication.
        // An unobserved value stays unknown. The next update can publish it
        // for lagged readers but must never rewrite a previous decision.
        let grace = match venue {
            Venue::Gate | Venue::Bitget => STEP,
            _ => 120,
        };
        if t == hi && t > now - grace {
            return Ok(());
        }
        return Err(quotes::Unpublished(format!(
            "{} 持仓量（{}）",
            venue.id(),
            super::replay::readable(t)
        ))
        .into());
    }
    Ok(())
}

pub(crate) fn supported(public: bool, lib: &Library) -> Result<()> {
    ensure!(
        !lib.uses_open_interest() || public,
        "策略需要合约持仓量，请选择交易所公开行情，或在离线任务中提供 data.open_interest"
    );
    Ok(())
}

/// Exact inner join on UTC seconds. A missing contributor suppresses that
/// timestamp for the entire group. Never add different clocks by row index.
pub(super) fn combine(sum: &mut Vec<OpenInterest>, leg: &[OpenInterest]) -> Result<()> {
    let mut leg = leg.iter().peekable();
    sum.retain_mut(|total| {
        while leg.next_if(|p| p.ts < total.ts).is_some() {}
        let Some(part) = leg.next_if(|p| p.ts == total.ts) else {
            return false;
        };
        total.value += part.value;
        total.visible_at = total.visible_at.max(part.visible_at);
        true
    });
    OpenInterest::validate(sum)
}

/// Calendar discovery only. Leave one bucket of margin on moving windows
/// so the first observation survives a close while the job is queued.
pub(super) async fn earliest(group: &Resolved, symbol: &str, now: i64) -> Result<(Venue, i64)> {
    let priority = !group.priority.open_interest.is_empty();
    let mut available = Vec::new();
    let mut error = None;
    for &venue in &group.open_interest {
        let result = async {
            let at = match venue {
                Venue::Binance => interest::first(&venue.contract(symbol)?)
                    .await?
                    .unwrap_or((now / DAY - 27) * DAY),
                Venue::Bitget => {
                    venues::bitget_window(symbol, now)
                        .await?
                        .first()
                        .context("无法确定 Bitget 持仓量起点")?
                        .ts
                        + STEP
                }
                _ => venues::rolling_limit(venue, now).context("无法确定持仓量起点")? + STEP,
            };
            Ok::<_, anyhow::Error>(at)
        }
        .await;
        match result {
            Ok(start) => available.push((venue, start)),
            Err(e) if priority && super::inputs::unavailable(&e) => error = Some(e),
            Err(e) => return Err(e),
        }
    }
    let choice = if priority {
        available.into_iter().min_by_key(|(_, t)| *t)
    } else {
        available.into_iter().max_by_key(|(_, t)| *t)
    };
    choice.ok_or_else(|| error.unwrap_or_else(|| anyhow::anyhow!("未选择持仓量交易所")))
}

fn choose_points(
    confirmed: &mut std::collections::BTreeMap<i64, OpenInterest>,
    rows: Vec<OpenInterest>,
) {
    for row in rows {
        confirmed.entry(row.ts).or_insert(row);
    }
}

async fn selected(
    inst: &Instrument,
    resolved: &Resolved,
    lo: i64,
    hi: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    if resolved.priority.open_interest.is_empty() {
        return read(inst, &resolved.open_interest, lo, hi, cache).await;
    }
    if lo > hi {
        return Ok(vec![]);
    }
    let now = Utc::now().timestamp();
    ensure!(
        lo >= 0 && hi <= now && hi - lo <= STEP * 1_100_000 && lo % STEP == 0 && hi % STEP == 0,
        "持仓量查询区间无效或过长"
    );
    let mut last = None;
    let mut confirmed = std::collections::BTreeMap::new();
    let mut published = false;
    for (i, &venue) in resolved.priority.open_interest.iter().enumerate() {
        let native = !super::feeds::configured(venue, &inst.symbol, true);
        let mut start = lo;
        if let Some(first) = venues::rolling_limit(venue, now)
            && native
        {
            start = lo.max((first + STEP - 1) / STEP * STEP);
        }
        if start > hi {
            continue;
        }
        let fetch = async {
            if venue == Venue::Bitget && native {
                let mut rows = venues::bitget_window(&inst.symbol, now).await?;
                rows.retain(|p| (lo..=hi).contains(&p.ts));
                if let Some(p) = rows.first() {
                    validate_public(venue, &rows, p.ts, hi, now)?;
                }
                return Ok(rows);
            }
            read(inst, &[venue].into(), start, hi, cache).await
        };
        let optional =
            cache.is_none() && hi - lo <= STEP && i + 1 < resolved.priority.open_interest.len();
        match super::inputs::candidate(optional, fetch).await {
            Ok(rows) => {
                published |= !rows.is_empty() || hi > now - STEP;
                choose_points(&mut confirmed, rows);
                if confirmed.len() as i64 == (hi - lo) / STEP + 1 {
                    break;
                }
            }
            Err(e) if super::inputs::unavailable(&e) => {
                eprintln!(
                    "market_priority channel=open_interest symbol={} unavailable={} from={lo} until={hi}",
                    inst.symbol,
                    venue.id()
                );
                last = Some(e)
            }
            Err(e) => return Err(e),
        }
    }
    if !published {
        return Err(last.unwrap_or_else(|| anyhow::anyhow!("持仓量优先来源都没有覆盖所选历史区间")));
    }
    let mut rows = confirmed.into_values().collect::<Vec<_>>();
    // An alternate can publish a later bucket sooner. Preserve the immutable
    // visibility prefix by delaying it, never make any point visible early.
    let mut visible = 0;
    for row in &mut rows {
        if visible > row.visible() {
            row.visible_at = Some(visible);
        }
        visible = row.visible();
    }
    OpenInterest::validate(&rows)?;
    Ok(rows)
}

async fn read(
    inst: &Instrument,
    group: &MarketGroup,
    lo: i64,
    hi: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    if lo > hi {
        return Ok(vec![]);
    }
    let now = Utc::now().timestamp();
    ensure!(
        lo >= 0 && hi <= now && hi - lo <= STEP * 1_100_000 && lo % STEP == 0 && hi % STEP == 0,
        "持仓量查询区间无效或过长"
    );
    ensure!(!group.is_empty(), "未选择持仓量交易所");
    // Check the shortest windows before requesting any larger history.
    for &venue in group {
        if let Some(first) = venues::rolling_limit(venue, now)
            && !super::feeds::configured(venue, &inst.symbol, true)
        {
            ensure!(
                lo >= first,
                "{} 的 5 分钟持仓量从 {} 起可用，未覆盖含预热的起点 {}。请缩短区间或提供离线快照",
                venue.id(),
                super::replay::readable((first + STEP - 1) / STEP * STEP),
                super::replay::readable(lo)
            );
        }
    }
    // Fetch independently but consume in the canonical order on every run.
    let gate_size = (inst.exchange == Venue::Gate.id()).then_some(inst.contract_size);
    let mut legs = stream::iter(group.clone())
        .map(|venue| leg(venue, &inst.symbol, lo, hi, now, gate_size, cache))
        .buffered(4);
    let mut sum = legs.try_next().await?.context("缺少行情来源")?;
    while let Some(rows) = legs.try_next().await? {
        combine(&mut sum, &rows)?;
    }
    Ok(sum)
}

pub(super) async fn leg(
    venue: Venue,
    symbol: &str,
    lo: i64,
    hi: i64,
    now: i64,
    gate_size: Option<f64>,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let native = Box::pin(async {
        match venue {
            Venue::Binance => venues::binance(symbol, lo, hi, now, cache).await,
            Venue::Gate => venues::gate(symbol, gate_size, lo, hi, now).await,
            Venue::Okx => venues::okx(symbol, lo, hi).await,
            Venue::Bitget => venues::bitget(symbol, lo, hi).await,
        }
    });
    // Binance chooses its verified day archives first. Only the unavailable
    // dates and today's REST data enter the alternate source chain.
    let rows = if venue == Venue::Binance {
        native.await
    } else {
        Box::pin(super::feeds::interest(venue, symbol, lo, hi, native)).await
    }
    .with_context(|| format!("读取 {} {symbol} 合约持仓量", venue.id()))?;
    validate_public(venue, &rows, lo, hi, now)?;
    Ok(rows)
}

pub(crate) async fn collect(
    source: &Source,
    inst: &Instrument,
    lib: &Library,
    group: &Resolved,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let Some(delay) = lib.interest_delays().max() else {
        return Ok(vec![]);
    };
    supported(matches!(source, Source::Public), lib)?;
    let lo = (start.div_euclid(STEP) + 1) * STEP - i64::from(delay);
    let hi = end.div_euclid(STEP) * STEP;
    let rows = selected(inst, group, lo, hi, cache).await?;
    if lo <= hi && rows.is_empty() {
        return Err(quotes::Unpublished("区间持仓量".into()).into());
    }
    Ok(rows)
}

/// Advance the immutable observed prefix. Never fetch on sub-minute ticks or
/// when a strategy does not use this source.
pub(super) async fn next(
    job: &Job,
    inst: &Instrument,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let Some(previous) = job.data.open_interest.last() else {
        return Ok(vec![]);
    };
    ensure!(
        inst.symbol == job.strategy.symbol,
        "持仓量来源与策略合约不匹配"
    );
    let hi = end.div_euclid(STEP) * STEP;
    if hi <= start {
        return Ok(vec![]);
    }
    let resolved = crate::market::sources::Resolved::from_input(
        job.data.data_sources.as_ref(),
        job.instrument.exchange.parse()?,
        inst.exchange.parse()?,
        &job.data.aggregate_exchanges,
    )?;
    advance(inst, &resolved, *previous, start, end, cache).await
}

pub(super) async fn advance(
    inst: &Instrument,
    group: &Resolved,
    previous: OpenInterest,
    start: i64,
    end: i64,
    cache: Option<&Cache>,
) -> Result<Vec<OpenInterest>> {
    let hi = end.div_euclid(STEP) * STEP;
    if hi <= start || previous.ts >= hi {
        return Ok(vec![]);
    }
    let mut rows = selected(inst, group, previous.ts + STEP, hi, cache).await?;
    let mut floor = previous.visible().max(start + 1);
    for row in &mut rows {
        if row.visible() < floor {
            row.visible_at = Some(floor);
        }
        floor = row.visible();
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn priority_fills_only_unpublished_buckets_without_moving_visibility() {
        let row = |ts, value, visible_at| OpenInterest {
            ts,
            value,
            visible_at,
        };
        let mut map = std::collections::BTreeMap::new();
        choose_points(&mut map, vec![row(300, 1., None), row(900, 3., None)]);
        choose_points(
            &mut map,
            vec![
                row(300, 10., None),
                row(600, 20., Some(620)),
                row(900, 30., None),
            ],
        );
        let rows = map.into_values().collect::<Vec<_>>();
        assert_eq!(
            rows.iter().map(|p| p.value).collect::<Vec<_>>(),
            [1., 20., 3.]
        );
        assert_eq!(OpenInterest::at(&rows, 600, 619), None);
        assert_eq!(OpenInterest::at(&rows, 600, 620), Some(20.));
    }
    #[test]
    fn aggregate_requires_every_leg_at_the_same_time_and_obeys_visibility() -> Result<()> {
        let q = |ts, value, visible_at| OpenInterest {
            ts,
            value,
            visible_at,
        };
        let mut first = vec![q(300, 1., Some(306)), q(600, 2., None)];
        let second = vec![q(300, 3., Some(309))];
        check(Venue::Gate, &second, 300, 600, 780)?;
        combine(&mut first, &second)?;
        assert_eq!(first.len(), 1);
        assert_eq!(OpenInterest::at(&first, 300, 308), None);
        assert_eq!(OpenInterest::at(&first, 300, 309), Some(4.));
        assert_eq!(OpenInterest::at(&first, 600, 1000), None);
        combine(&mut first, &[q(600, 1., None)])?;
        assert!(first.is_empty());
        let mut partial = vec![q(300, 1., None), q(900, 2., None), q(1200, 3., None)];
        let other = vec![q(300, 1., None), q(600, 10., None), q(1200, 4., None)];
        validate_public(Venue::Gate, &partial, 300, 1200, 1500)?;
        combine(&mut partial, &other)?;
        assert_eq!(partial, vec![q(300, 2., None), q(1200, 7., None)]);
        assert!(OpenInterest::at(&partial, 900, 1200).is_none());
        let mut coverage = Coverage::default();
        coverage.observe(&partial[..1]);
        coverage.observe(&[]);
        coverage.observe(&partial[1..]);
        assert_eq!(coverage.points, 2);
        assert_eq!(coverage.missing, 2);
        assert_eq!(coverage.first_gap, Some(600));
        assert_eq!(coverage.through(1499).pending_at, None);
        assert_eq!(coverage.through(1500).pending_at, Some(1500));
        coverage.observe(&[q(1500, 2., Some(1550))]);
        assert_eq!(coverage.through(1560).pending_at, None);
        assert_eq!(coverage.missing, 2);
        assert!(check(Venue::Gate, &second, 300, 600, 900).is_err());
        assert!(
            check(
                Venue::Gate,
                &[q(300, 1., None), q(900, 2., None)],
                300,
                900,
                903
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn group_is_canonical_and_vetted_by_the_shared_venue_type() -> Result<()> {
        let a: MarketGroup = serde_json::from_value(json!(["binance", "gate", "gate"]))?;
        let b: MarketGroup = serde_json::from_value(json!(["gate", "binance"]))?;
        assert_eq!(a, b);
        assert_eq!(a.len(), 2);
        assert!(serde_json::from_value::<MarketGroup>(json!(["spot"])).is_err());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "reads the four public exchanges without a trading account"]
    async fn public_markets_match_independent_snapshots() -> Result<()> {
        let end = (Utc::now().timestamp() / STEP - 3) * STEP;
        let lo = end - 2 * STEP;
        for symbol in ["ETH_USDT", "BTC_USDT"] {
            let mut sum = vec![0.; 3];
            let mut group = MarketGroup::new();
            for venue in [Venue::Gate, Venue::Bitget, Venue::Okx, Venue::Binance] {
                let inst = Source::Public.instrument(venue.id(), symbol).await?;
                let rows = read(&inst, &MarketGroup::from([venue]), lo, end, None).await?;
                assert_eq!(rows.len(), 3);
                for (s, row) in sum.iter_mut().zip(&rows) {
                    assert!(row.value > 0.);
                    *s += row.value;
                }
                println!("{symbol} {} {} {}", venue.id(), end, rows[2].value);
                group.insert(venue);
            }
            let inst = Source::Public.instrument("gate", symbol).await?;
            let combined = read(&inst, &group, lo, end, None).await?;
            assert_eq!(combined.iter().map(|r| r.value).collect::<Vec<_>>(), sum);
            // Simulate a frozen seed followed by a late middle publication.
            // The job's execution market is deliberately not the signal one.
            let mut job: Job = crate::domain::decode(include_bytes!("../../examples/rising.json"))?;
            job.instrument.exchange = "okx".into();
            job.strategy.symbol = symbol.into();
            job.data.open_interest = combined[..1].to_vec();
            group.remove(&Venue::Gate);
            job.data.aggregate_exchanges = group;
            let middle = end - STEP;
            let update = next(&job, &inst, middle, end, None).await?;
            assert_eq!(update.len(), 2);
            assert_eq!(update[0].value, sum[1]);
            assert_eq!(update[1], combined[2]);
            assert_eq!(OpenInterest::at(&update, middle, middle), None);
            assert_eq!(OpenInterest::at(&update, middle, end), Some(sum[1]));
            println!("{symbol} {} sum {}", end, sum[2]);
        }
        Ok(())
    }
    #[test]
    fn archive_never_backfills_an_earlier_gap() {
        let rows = [OpenInterest {
            ts: 300,
            value: 12.3,
            visible_at: None,
        }];
        assert!(check(Venue::Binance, &rows, 300, 600, 605).is_ok());
        assert!(check(Venue::Binance, &rows, 0, 600, 605).is_err());
        assert!(check(Venue::Binance, &rows, 300, 600, 900).is_err());
        assert!(check(Venue::Binance, &rows, 300, 900, 905).is_err());
    }
    #[tokio::test]
    #[ignore = "read-only verified Binance daily archive and recent public REST observation"]
    async fn public_quantity_archive_and_rest() -> Result<()> {
        let now = Utc::now().timestamp();
        let day = (now / DAY - 40) * DAY;
        let past = venues::binance("BTC_USDT", day, day + DAY - STEP, now, None).await?;
        check(Venue::Binance, &past, day, day + DAY - STEP, now)?;
        assert_eq!(past.len(), 288);
        // Public REST can contain interior gaps. Validate paging, bounds
        // and ordering independently of completeness of the recent tape.
        let end = (now / STEP - 3) * STEP;
        let recent = venues::binance_rest("ETHUSDT", end - 501 * STEP, end).await?;
        validate_public(Venue::Binance, &recent, end - 501 * STEP, end, now)?;
        assert!(recent.first().is_some_and(|p| p.ts == end - 501 * STEP));
        assert!(recent.last().is_some_and(|p| p.ts == end));
        assert!((2..=502).contains(&recent.len()));
        assert!(past.iter().chain(&recent).all(|v| v.value > 0.));
        Ok(())
    }
}
