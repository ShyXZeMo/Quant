//! Public observations for incremental calibration only. No signed client,
//! API keys, account, order or sample-feed fallback. New 10s observations
//! cannot be inserted into an immutable tick-verified historical report.
pub(super) mod klines;
use super::{
    Compiled,
    dataset::{Index, Market},
};
use crate::{
    domain::{Bar, Instrument},
    exchange::public::Feed,
    learning::PriceModel,
    workbench::{cross, history::cache::Cache, quotes, ticks::Window},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
mod minutes;
pub(super) mod observed;
pub(super) use crate::workbench::funding::rates;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedSpec {
    pub trade_volume: f64,
    pub source_volume: f64,
    pub price_venue: Option<String>,
}

pub(super) struct Batch {
    pub start: i64,
    pub bars: Vec<Bar>,
    pub openings: Option<Vec<f64>>,
    pub marks: Vec<Bar>,
    pub funding: Vec<(i64, f64)>,
}
pub(super) fn contract(symbol: &str, venue: &str, volume: f64) -> Result<Instrument> {
    ensure!(quotes::symbol_ok(symbol), "公开合约代码无效");
    let inst = Instrument {
        symbol: symbol.to_owned(),
        exchange: venue.into(),
        tick_size: 0.01,
        lot_size: volume,
        contract_size: volume,
    };
    inst.validate()?;
    Ok(inst)
}
use crate::workbench::quotes::continuous as complete;
pub(super) async fn range(inst: &Instrument, step: u32, start: i64, end: i64) -> Result<Vec<Bar>> {
    if start == end {
        return Ok(Vec::new());
    }
    let source = || format!("{} {} {} 秒行情未就绪", inst.exchange, inst.symbol, step);
    if end - start == i64::from(step) && start % i64::from(step) == 0 {
        // As in the ordinary close clock, a late native 5m can be
        // reconstructed only from all five verified same-contract minutes.
        return Ok(vec![
            quotes::closed(inst, step, start)
                .await
                .with_context(source)?,
        ]);
    }
    let rows = if inst.exchange == "gate" && step <= 300 {
        crate::workbench::history::range(inst, step, start, end).await
    } else {
        quotes::recent(inst, step, start, end).await
    }
    .with_context(source)?;
    complete(&rows, step, start, end).with_context(source)?;
    Ok(rows)
}
pub(super) async fn chart_range(
    cache: &Cache,
    inst: &Instrument,
    step: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    if let Some(rows) = cache.chart_daily(inst, step, start, end).await {
        complete(&rows, step, start, end)?;
        return Ok(rows);
    }
    range(inst, step, start, end).await
}

pub(in crate::workbench) async fn marks(
    inst: &Instrument,
    interval: u32,
    start: i64,
    end: i64,
) -> Result<Vec<Bar>> {
    let feed = Feed::new(inst, interval)?;
    let mut cursor = start;
    let mut rows = vec![];
    while cursor < end {
        let to = (cursor + feed.mark_limit() * i64::from(interval)).min(end);
        let body = quotes::window(feed.mark_url(cursor, to), to).await?;
        rows.extend(feed.decode_marks(&body, cursor, to)?);
        cursor = to;
    }
    complete(&rows, interval, start, end)?;
    Ok(rows)
}
pub(super) async fn spot(main: &Instrument, mut cursor: i64, to: i64) -> Result<Vec<Bar>> {
    let feed = Feed::new(main, 300)?;
    let mut out = Vec::new();
    while cursor < to {
        let hi = (cursor + feed.page_size().min(900) * 300).min(to);
        let raw = quotes::window(feed.spot_url(cursor, hi), hi).await?;
        let rows = feed.spot_bars(&raw, cursor, hi)?;
        complete(&rows, 300, cursor, hi).context("组合价格的现货收盘尚未发布")?;
        out.extend(rows);
        cursor = hi;
    }
    Ok(out)
}
// A missing file or a hole in a well-formed grid is recoverable. Reject
// malformed prices, duplicate rows, bad ordering and late observations.
fn chart_grid(input: Result<Vec<Bar>>, step: u32, from: i64, to: i64) -> Result<Option<Vec<Bar>>> {
    let rows = match input {
        Ok(rows) => rows,
        Err(e) if quotes::missing(&e) || quotes::temporary(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let width = i64::from(step);
    ensure!(
        from < to && from % width == 0 && to % width == 0,
        "图表归档边界无效"
    );
    let mut previous = from;
    for b in &rows {
        b.validate(step)?;
        ensure!(
            b.ts > previous && b.ts <= to && b.ts % width == 0 && b.visible() == b.ts,
            "图表归档顺序或收盘时间无效"
        );
        previous = b.ts;
    }
    Ok((rows.len() as i64 * width == to - from).then_some(rows))
}

/// Gate's REST spot feed retains only the last 10,000 candles. For an
/// older chart fit, read the same market's daily files and verify the
/// entire five-minute grid. A partial file never advances a checkpoint.
pub(super) async fn chart_spot(
    cache: &Cache,
    main: &Instrument,
    mut cursor: i64,
    to: i64,
) -> Result<Vec<Bar>> {
    let mut out = Vec::new();
    let rest_since = (chrono::Utc::now().timestamp() / 300 - 9900) * 300;
    while main.exchange == "gate" && cursor < rest_since && cursor < to {
        let hi = ((cursor / 86400 + 1) * 86400).min(to);
        let file = crate::workbench::history::spot_day(main, cursor, hi).await;
        let rows = match chart_grid(file, 300, cursor, hi)? {
            Some(rows) => rows,
            None => cache.chart_deals(main, cursor, hi).await?,
        };
        complete(&rows, 300, cursor, hi).context("图表现货归档缺少收盘数据")?;
        out.extend(rows);
        cursor = hi;
    }
    out.extend(spot(main, cursor, to).await?);
    Ok(out)
}
fn last<const N: usize>(rows: &[[f64; N]], start: i64) -> i64 {
    rows.last().map_or(start, |r| r[0] as i64)
}
pub(super) fn quote(b: Bar) -> [f64; 5] {
    [b.ts as f64, b.open, b.high, b.low, b.close]
}
/// The finest public observation expires quickly. Missing intervals are
/// accounted for explicitly. Older verified data is never re-dated.
pub(super) async fn gather(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    previous: i64,
    until: i64,
) -> Result<Batch> {
    let start = price_start(previous, until);
    let cfg = index.refresh.as_ref().context("此数据源未开通增量行情")?;
    let inst = contract(&index.symbol, &index.venue, cfg.trade_volume)?;
    let (mut batch, funding) = tokio::try_join!(
        prices(index, c, m, previous, until),
        rates(&inst, start, until)
    )?;
    batch.funding = funding;
    Ok(batch)
}

fn price_start(previous: i64, until: i64) -> i64 {
    if until - previous > 94000 {
        (until - 86400) / 300 * 300
    } else {
        previous
    }
}

// Account clocks collect prices only. Verified archives and shared model
// checkpoints use gather() and continue to require complete funding history.
pub(super) async fn prices(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    previous: i64,
    until: i64,
) -> Result<Batch> {
    let cfg = index.refresh.as_ref().context("此数据源未开通增量行情")?;
    let step = i64::from(index.interval);
    ensure!(
        native(&index.venue, index.interval),
        "该周期须从连续逐笔和标记价实时生成，不允许用分钟线推测"
    );
    ensure!(until > previous && until % step == 0, "未到下一个收盘时点");
    let start = price_start(previous, until);
    if start > previous {
        *m = Market::default();
    }
    let inst = contract(&index.symbol, &index.venue, cfg.trade_volume)?;
    let (bars, marks, ()) = tokio::try_join!(
        range(&inst, index.interval, start, until),
        marks(&inst, index.interval, start - step, until),
        Candles::Native.auxiliary(index, c, m, start, until, start > previous)
    )?;
    Ok(Batch {
        start,
        openings: None,
        bars,
        marks,
        funding: vec![],
    })
}

pub(super) fn capable(venue: &str, step: u32) -> bool {
    venue.parse::<crate::exchange::venue::Venue>().is_ok()
        && crate::market::policy::SAMPLES.contains(&step)
}
pub(in crate::workbench) fn native(venue: &str, step: u32) -> bool {
    capable(venue, step) && (step >= 60 || (venue == "gate" && step == 10))
}

/// Only a historical replay may ask another venue for missing public
/// candles. Account clocks and incremental model updates always use Native.
#[derive(Clone, Copy)]
pub(super) enum Candles<'a> {
    Native,
    Research(&'a super::historical::History<'a>),
    // Only a chart replay may derive the price model's missing minute
    // input from its already verified samples on the very same contract.
    Chart {
        cache: &'a Cache,
        instrument: &'a Instrument,
        bars: &'a [Bar],
        step: u32,
    },
}

impl Candles<'_> {
    async fn range(self, inst: &Instrument, step: u32, from: i64, to: i64) -> Result<Vec<Bar>> {
        match self {
            Self::Chart {
                instrument,
                bars,
                step: base,
                cache,
            } if step == 60
                && base <= 60
                && 60 % base == 0
                && inst.exchange == "gate"
                && instrument.exchange == inst.exchange
                && instrument.symbol == inst.symbol
                && from < to =>
            {
                minutes::gate(cache, instrument, inst, bars, base, from, to).await
            }
            Self::Chart { cache, .. } => chart_range(cache, inst, step, from, to).await,
            Self::Native => range(inst, step, from, to).await,
            Self::Research(history) => history.bars(inst, step, from, to).await,
        }
    }

    async fn prices(
        self,
        index: &Index,
        m: &mut Market,
        spec: &FeedSpec,
        start: i64,
        until: i64,
        delay: u32,
    ) -> Result<()> {
        let venue = spec
            .price_venue
            .as_deref()
            .context("数据源尚未启用组合价格的增量行情")?;
        let main = contract(&index.symbol, venue, 1.)?;
        let peer = contract(index.reference.as_ref().context("缺少计价参照")?, venue, 1.)?;
        let from = start - i64::from(delay);
        let five = from / 300 * 300 - 289 * 300;
        let to = until / 300 * 300;
        // The account feed already fetched these closed five-minute bars for
        // indicator warm-up. Reuse only a contiguous same-market extension.
        if venue == index.venue {
            let after = last(&m.asset, five) as f64;
            let start = m.five.partition_point(|r| r[0] <= after);
            let mut previous = after;
            for bar in &m.five[start..] {
                if bar[0] != previous + 300. || bar[0] > to as f64 {
                    break;
                }
                m.asset.push([bar[0], bar[1], bar[2], bar[3], bar[4]]);
                previous = bar[0];
            }
        }
        let (a, b, c) = tokio::try_join!(
            self.range(&main, 300, last(&m.asset, five), to),
            self.range(&peer, 300, last(&m.relative, five), to),
            self.range(
                &main,
                60,
                last(&m.minute, from / 60 * 60 - 12 * 60),
                until / 60 * 60
            )
        )?;
        m.asset.extend(a.into_iter().map(quote));
        m.relative.extend(b.into_iter().map(quote));
        m.minute.extend(c.into_iter().map(quote));
        let cursor = last(&m.quoted, five);
        let rows = match self {
            Self::Chart { cache, .. } => chart_spot(cache, &main, cursor, to).await?,
            Self::Research(history) => history.spot(&main, cursor, to).await?,
            Self::Native => spot(&main, cursor, to).await?,
        };
        m.quoted.extend(rows.into_iter().map(quote));
        Ok(())
    }

    async fn cross_market(
        self,
        index: &Index,
        c: &Compiled,
        m: &mut Market,
        start: i64,
        until: i64,
    ) -> Result<()> {
        let Some(name) = &c.recipe.screen.reference else {
            return Ok(());
        };
        let reference = contract(name, &index.venue, 1.)?;
        let main = contract(&index.symbol, &index.venue, 1.)?;
        let left = start / 300 * 300 - 50 * 300;
        let from = last(&m.main, left);
        m.main.extend(
            m.five
                .iter()
                .filter(|r| r[0] > from as f64)
                .map(|b| [b[0], b[4]]),
        );
        let candles = self
            .range(&reference, 300, last(&m.peer, left), until / 300 * 300)
            .await?;
        m.peer
            .extend(candles.into_iter().map(|b| [b.ts as f64, b.close]));
        if c.recipe.screen.basis.is_some() {
            let begin = start / 3600 * 3600 - 3600;
            let to = until / 3600 * 3600;
            let hourly = async |inst: &Instrument, since| match self {
                Self::Research(history) => history.hourly(inst, since, to).await,
                _ => cross::spot(inst, since, to).await,
            };
            let (a, b) = tokio::try_join!(
                hourly(&main, last(&m.spot, begin)),
                hourly(&reference, last(&m.other, begin))
            )?;
            m.spot.extend(a.into_iter().map(|(t, v)| [t as f64, v]));
            m.other.extend(b.into_iter().map(|(t, v)| [t as f64, v]));
        }
        Ok(())
    }

    /// Prime only the slower, confirmed inputs when a venue does not publish
    /// subminute klines. The fast clock begins with the next full WS window.
    pub(super) async fn auxiliary(
        self,
        index: &Index,
        c: &Compiled,
        m: &mut Market,
        start: i64,
        until: i64,
        prime: bool,
    ) -> Result<()> {
        let cfg = index.refresh.as_ref().context("数据源没有增量配置")?;
        let base = contract(&index.symbol, &index.venue, cfg.source_volume)?;
        let warmup = i64::try_from(c.plan.strategy.warmup.max(c.plan.strategy.clean_warmup))? + 64;
        let period = i64::from(c.plan.strategy.period_secs);
        let preload = if prime {
            ((warmup * period / 300).max(600) + 24).min(9400)
        } else {
            60
        };
        ensure!(
            !prime || warmup * period / 300 <= preload,
            "预热超过公开行情覆盖范围"
        );
        let first = last(&m.five, start / 300 * 300 - preload * 300);
        let last_close = until / 300 * 300;
        let history = if let Self::Research(h) = self {
            Some(h)
        } else {
            None
        };
        let input_cache = match self {
            Self::Research(h) => Some(h.cache),
            Self::Chart { cache, .. } => Some(cache),
            Self::Native => None,
        };
        let five = if let Some(group) = &c.inputs
            && group.changes_bars(base.exchange.parse()?)
        {
            let mut replacements = vec![];
            let rows = Box::pin(crate::workbench::inputs::load(
                group,
                &base.symbol,
                300,
                first,
                last_close,
                input_cache.map(|cache| (cache, &mut replacements)),
            ))
            .await?;
            if let Some(h) = history {
                h.record(replacements)?;
            }
            rows
        } else {
            self.range(&base, 300, first, last_close).await?
        };
        if let Some(group) = &c.inputs
            && c.plan.library.uses_open_interest()
            && last_close > first
        {
            use crate::workbench::interest;
            let cache = input_cache;
            let rows = if let Some(previous) = m.interest.last() {
                interest::advance(&base, group, *previous, start, last_close, cache).await?
            } else {
                interest::collect(
                    &crate::workbench::tape::Source::Public,
                    &base,
                    &c.plan.library,
                    group,
                    first,
                    last_close,
                    cache,
                )
                .await?
            };
            crate::market::OpenInterest::append(&mut m.interest, rows)?;
        }
        m.five.extend(
            five.into_iter()
                .map(|b| [b.ts as f64, b.open, b.high, b.low, b.close, b.volume]),
        );
        self.cross_market(index, c, m, start, until).await?;
        if let Some(PriceModel::Ensemble { delay_secs, .. }) = &c.recipe.price {
            self.prices(index, m, cfg, start, until, *delay_secs)
                .await?;
        }
        Ok(())
    }
}

fn compact<const N: usize>(rows: &mut Vec<[f64; N]>, cut: i64) {
    let left = rows.partition_point(|r| r[0] < cut as f64);
    rows.drain(..left);
}
pub(super) fn retain(m: &mut Market, now: i64) {
    crate::market::OpenInterest::trim(&mut m.interest);
    compact(&mut m.five, now - 18000);
    for data in [&mut m.main, &mut m.peer, &mut m.spot, &mut m.other] {
        compact(data, now - 18000);
    }
    for data in [&mut m.asset, &mut m.minute, &mut m.quoted, &mut m.relative] {
        compact(data, now - 174000);
    }
}

pub(in crate::workbench) async fn prior(
    inst: &Instrument,
    until: i64,
    step: i64,
    lookback: i64,
    observed: f64,
) -> Result<std::collections::VecDeque<[f64; 2]>> {
    let n = (lookback + step - 1) / step + 1;
    ensure!(n * step <= 94000, "回踩观察期超出实时采样可覆盖的范围");
    if !native(&inst.exchange, step as u32) {
        return Ok([[until as f64, observed]].into());
    }
    let bars = range(inst, step as u32, until - n * step, until).await?;
    Ok(bars.into_iter().map(|b| [b.ts as f64, b.close]).collect())
}

/// Only retry reads, never a transition of the learning cursor or an order.
/// Lookback buffers are append-only and each range begins after its own
/// watermark, so a late reference candle cannot duplicate earlier input.
pub(super) async fn settled(
    index: &Index,
    c: &Compiled,
    m: &mut Market,
    start: i64,
    end: i64,
    observed: Option<Window>,
) -> Result<Batch> {
    use tokio::time::{Duration, Instant, sleep, timeout_at};
    let mut last = None;
    let deadline = Instant::now() + Duration::from_millis(7800);
    for delay in [0, 250, 650, 1000, 1450, 1900] {
        if Instant::now() + Duration::from_millis(delay) >= deadline {
            break;
        }
        if delay != 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        // A custom plan may have several sequential priority candidates.
        // Give the fallback the remaining budget instead of repeatedly
        // cancelling its request after the slowest candidate times out.
        let limit = if c.inputs.is_some() {
            deadline
        } else {
            deadline.min(Instant::now() + Duration::from_millis(3200))
        };
        let collect = async {
            if let Some(window) = observed {
                let bar = window.bar;
                let spec = index.refresh.as_ref().context("数据源没有增量配置")?;
                let inst = contract(&index.symbol, &index.venue, spec.trade_volume)?;
                ensure!(
                    bar.ts == end && start + i64::from(index.interval) == end && bar.mark.is_some(),
                    "逐笔采样窗口不完整"
                );
                bar.validate(index.interval)?;
                if native(&index.venue, index.interval) {
                    let tick = c.profile.execution_modules.context.tick_size;
                    // Bitget may return a provisional candle with the correct
                    // timestamp. Validate before advancing auxiliary series
                    // (the five-minute indicator may use this same candle).
                    if index.venue == "bitget" {
                        quotes::checked_close(&inst, index.interval, start, |published| {
                            window.verify(&index.venue, tick, published)
                        })
                        .await?;
                    }
                    let mut batch = prices(index, c, m, start, end).await?;
                    let candle = batch.bars.first_mut().context("尚未发布收盘行情")?;
                    window.verify(&index.venue, tick, *candle)?;
                    // Keep the exchange OHLCV in the cache. Only this order
                    // clock uses the actual opening transaction.
                    candle.open = bar.open;
                    return Ok(batch);
                }
                Candles::Native
                    .auxiliary(index, c, m, start, end, false)
                    .await?;
                return Ok(Batch {
                    start,
                    bars: vec![bar],
                    openings: None,
                    marks: vec![],
                    funding: vec![],
                });
            }
            prices(index, c, m, start, end).await
        };
        match timeout_at(limit, collect).await {
            Ok(Ok(batch)) => return Ok(batch),
            Ok(Err(err))
                if err.is::<crate::market::collector::Throttled>()
                    || (err.is::<reqwest::Error>() && !quotes::temporary(&err)) =>
            {
                return Err(err);
            }
            Ok(Err(err)) => last = Some(err),
            Err(e) => last = Some(anyhow::Error::new(e).context("收盘数据补读超时")),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("本次收盘数据补读已超时")))
        .context("无法取得完整收盘数据")
}
