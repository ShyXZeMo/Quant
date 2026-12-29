//! Binance publishes closed USD-M days independently from its live contract API.
//! This is a distinct, immutable research source. It cannot seed a follow,
//! authorize a trade, or supply contract specifications to an account.
use super::{
    history::cache::{Cache, interest},
    replay::{Research, check_range, readable},
    tape::{Source, aggregate},
};
use crate::{
    config::{JOB_FORMAT, Job},
    domain::{Bar, Instrument},
    exchange::venue::Venue,
    jobs::Preparation,
    market::{Dataset, OpenInterest, archive},
    storage::Store,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::task::spawn_blocking;

const DAY: i64 = 86400;
const OI: i64 = 300;
const SOURCE: &str = "binance-daily";
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

// Historical simulation assumptions for linear USDT contracts, recorded
// in every snapshot. Never infer live order filters from candle precision.
pub(super) fn instrument(symbol: &str) -> Option<Instrument> {
    let tick_size = match symbol {
        "BTC_USDT" => 0.1,
        "ETH_USDT" => 0.01,
        _ => return None,
    };
    Some(Instrument {
        exchange: "binance".into(),
        symbol: symbol.into(),
        tick_size,
        lot_size: 0.001,
        contract_size: 1.0,
    })
}

fn complete_days(end: i64, oi: bool, now: i64) -> bool {
    // The last candle on day D closes at midnight on D+1. The OI
    // observation at exactly midnight belongs to the *next* metrics file.
    let today = now.div_euclid(DAY) * DAY;
    end > 0 && if oi { end < today } else { end <= today }
}

async fn candles(cache: &Cache, symbol: &str, day: i64, step: u32) -> Result<(Vec<Bar>, bool)> {
    cache
        .binance_page(symbol, day, step)
        .await
        .with_context(|| {
            format!(
                "币安 {symbol} {} 的 K 线日档缺失或未通过校验，请检查归档发布日期和网络",
                readable(day)
            )
        })
}

// For an explicitly historical chart use the same price and close clock as
// the backtest. Never truncate a request for live bars to the previous day.
pub(crate) async fn chart(
    db: &Store,
    a: &Access,
    symbol: &str,
    step: u32,
    start: i64,
    end: i64,
) -> Result<Option<Vec<Bar>>> {
    if !complete_days(end, false, Utc::now().timestamp())
        || instrument(symbol).is_none()
        || start < 0
        || start >= end
        || end - start > 301 * DAY
        || !step.is_multiple_of(60)
        || step == 0
    {
        return Ok(None);
    }
    let base = if step.is_multiple_of(300) && start % 300 == 0 && end % 300 == 0 {
        300
    } else {
        60
    };
    if start % 60 != 0 || end % 60 != 0 {
        return Ok(None);
    }
    let _slot = DOWNLOADS.acquire().await?;
    let cache = Cache::open(db, a).await?;
    let mut rows = Vec::new();
    let mut pending = stream::iter(start / DAY..=(end - 1) / DAY)
        .map(|i| candles(&cache, symbol, i * DAY, base))
        .buffered(3);
    while let Some((bars, _)) = pending.try_next().await? {
        rows.extend(bars.into_iter().filter(|v| v.ts > start && v.ts <= end));
    }
    check_range(&rows, base, start, end)?;
    Ok(Some(aggregate(rows, base, step, start, end)))
}

impl Research {
    pub(crate) fn binance_daily(&self) -> bool {
        self.source == SOURCE
    }

    /// Called only by one-off research submissions, after the server has
    /// resolved the saved revision and clock. Source is part of the job key.
    pub(crate) fn select_daily_history(&mut self, now: i64) -> Result<()> {
        if self.source != "public"
            || self.exchange != "binance"
            // Fixed daily archives cannot apply configured price substitutions
            // or an administrator's selected historical route.
            || crate::market::sources::Backfill::from_profile(&self.profile)?.explicit_fallback()
            || self.market_sources.is_some()
            || self.data_sources.is_some()
            || !self.aggregate_exchanges.is_empty()
            || self.signal_version.is_some()
            || instrument(&self.symbol).is_none()
            || !matches!(self.sample_seconds, 60 | 300)
            || self.requires_prints()
            || !complete_days(self.until, false, now)
            || self.research_settings.basis_id.is_some()
        {
            return Ok(());
        }
        let (plan, _) = self.compile()?;
        if plan.strategy.timing == crate::strategy::Timing::Close
            && plan.strategy.cross_market().is_none()
            && plan.strategy.events.is_none()
            && complete_days(self.until, plan.library.uses_open_interest(), now)
        {
            self.source = SOURCE.into();
            self.market_sources = None;
        }
        Ok(())
    }

    pub(crate) async fn prepare_daily(
        &self,
        db: &Store,
        a: &Access,
        progress: &Preparation,
    ) -> Result<Job> {
        let (plan, simulation) = self.compile()?;
        let step = self.sample_seconds;
        let until = self.until;
        let delay = plan.library.interest_delays().max();
        let now = Utc::now().timestamp();
        ensure!(
            self.binance_daily()
                && self.exchange == "binance"
                && self.data_sources.is_none()
                && self.aggregate_exchanges.is_empty()
                && matches!(step, 60 | 300)
                && !self.requires_prints()
                && self.signal_version.is_none()
                && plan.strategy.timing == crate::strategy::Timing::Close
                && self.research_settings.basis_id.is_none()
                && plan.strategy.cross_market().is_none()
                && plan.strategy.events.is_none()
                && complete_days(until, delay.is_some(), now),
            "此任务不能使用币安历史日档"
        );
        let inst = instrument(&self.symbol).context("该合约没有历史撮合规格")?;
        let basis = self.research_basis(db, a, &plan).await?;
        let contract = Venue::Binance.contract(&self.symbol)?;
        // Start warmup on a whole UTC day when it is also a strategy boundary.
        // The requested trade_from is unchanged. Extra bars only warm indicators.
        let first = self.first(&Source::Public, &plan)?;
        let midnight = first / DAY * DAY;
        let start = if midnight % i64::from(plan.strategy.period_secs) == 0 {
            midnight
        } else {
            first
        };
        let width = i64::from(step);
        ensure!(
            start >= 0 && until > start && (until - start) / width <= 1_100_000,
            "币安日档区间过长，请缩短回测区间或使用 5 分钟采样"
        );
        let lo = delay.map(|d| (start / OI + 1) * OI - i64::from(d));
        let hi = until / OI * OI;
        let cache = Cache::open(db, a).await?;
        let _slot = DOWNLOADS.acquire().await?;
        progress.phase("loading");
        progress.activity("校验币安 USD-M 日归档", 0, ((until - start) / width) as u64);
        let root = db.workspace(&a.workspace).join("inputs");
        let spec = inst.clone();
        let mut writer = spawn_blocking(move || archive::Writer::new(&root, &spec, step)).await??;
        let mut open_interest = vec![];
        let first_day = lo.unwrap_or(start).min(start) / DAY;
        let last_day = if lo.is_some() {
            hi.max(until - 1)
        } else {
            until - 1
        } / DAY;
        let (cache, contract, symbol) = (&cache, contract.as_str(), self.symbol.as_str());
        let mut days = stream::iter(first_day..=last_day)
            .map(|i| async move {
                let day = i * DAY;
                let mut interest_rows = vec![];
                if let Some(lower) = lo && day+DAY > lower && day <= hi {
                    let rows = interest::day(Some(cache),contract,day).await.with_context(|| {
                        format!("币安 {contract} {} 的持仓量日档缺失或未通过校验，请检查归档发布日期和网络",readable(day))
                    })?;
                    interest_rows.extend(rows.into_iter().filter(|v| (lower..=hi).contains(&v.ts)));
                }
                let from = day.max(start);
                let to = (day+DAY).min(until);
                let mut chunk = None;
                if to > from {
                    let (mut rows,hit) = candles(cache,symbol,day,step).await?;
                    rows.retain(|v| v.ts>from && v.ts<=to);
                    check_range(&rows,step,from,to)?;
                    chunk = Some((rows,hit));
                }
                Ok::<_,anyhow::Error>((chunk,interest_rows))
            }).buffered(3);
        while let Some((chunk, interest_rows)) = days.try_next().await? {
            open_interest.extend(interest_rows);
            if let Some((rows, hit)) = chunk {
                let count = rows.len() as u64;
                writer = spawn_blocking(move || -> Result<_> {
                    writer.extend(rows.into_iter().map(Ok))?;
                    Ok(writer)
                })
                .await??;
                if hit {
                    progress.add(count, 0);
                } else {
                    progress.add(0, count);
                }
            }
        }
        if let Some(lower) = lo {
            OpenInterest::validate(&open_interest)?;
            ensure!(!open_interest.is_empty(), "币安历史区间没有持仓量");
            super::interest::check(
                crate::exchange::venue::Venue::Binance,
                &open_interest,
                lower,
                hi,
                now,
            )?;
        }
        let store = db.clone();
        let meta = spawn_blocking(move || {
            let _guard = store.write_guard()?;
            writer.finish()
        })
        .await??;
        ensure!(
            meta.from == start + width
                && meta.to == until
                && meta.rows == ((until - start) / width) as u64,
            "币安日档覆盖范围不正确"
        );
        Ok(Job {
            format: JOB_FORMAT.to_owned(),
            instrument: inst,
            strategy: plan.strategy,
            simulation,
            basis,
            data: Dataset {
                signal_bars: Default::default(),
                data_sources: None,
                aggregate_exchanges: Default::default(),
                open_interest,
                ordered: None,
                replacements: vec![],
                cross: Default::default(),
                version: format!("Binance USD-M daily / {step}s / {}", &meta.id[..12]),
                interval_secs: step,
                bars: vec![],
                events: vec![],
                references: Default::default(),
                archive: Some(meta.id),
                trade_from: Some(self.from),
                warmup_5m: vec![],
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn midnight_candle_and_metrics_have_distinct_publication_days() {
        let midnight = 21000 * DAY;
        let now = midnight + 3600;
        assert!(complete_days(midnight, false, now));
        assert!(!complete_days(midnight, true, now));
        assert!(complete_days(midnight - 300, true, now));
        assert!(!complete_days(midnight + 300, false, now));
        assert!(!complete_days(0, false, now));
    }

    #[test]
    fn never_guess_a_contract_for_another_pair() {
        assert!(instrument("SOL_USDT").is_none());
        assert!(instrument("BTC_USDT/../").is_none());
        assert_eq!(instrument("BTC_USDT").unwrap().tick_size, 0.1);
        assert_eq!(instrument("ETH_USDT").unwrap().units(), 0.001);
    }
}
