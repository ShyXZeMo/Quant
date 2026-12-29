//! One immutable tape per submitted research run. The exact profile, display
//! interval and user overrides are preserved separately from the native job.
use super::{catalog::Catalog, quotes, tape::Source};
use crate::{
    config::{JOB_FORMAT, Job},
    domain::{Bar, fingerprint},
    exchange::venue::{MarketGroup, Venue},
    jobs::{Preparation, RunRecord},
    market::Dataset,
    storage::Store,
    strategy::Plan,
    workspace::Access,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Default, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_usdt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leverage: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_notional_usdt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_notional_usdt: Option<f64>,
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct Request {
    /// Explicit opt-in when replaying the immutable bootstrap tape.
    pub workspace_snapshot: bool,
    /// The desk's historical-only form must never fall back to a live API,
    /// a different tape, or an automatically advancing range.
    pub require_daily: bool,
    pub trade_archive: Option<String>,
    pub exchange: Option<String>,
    pub signal_source: Option<SignalSource>,
    pub data_sources: Option<crate::market::sources::DataSources>,
    pub aggregate_exchanges: Option<MarketGroup>,
    pub symbol: String,
    pub start: String,
    pub end: String,
    pub strategy_id: Option<String>,
    pub revision: Option<u64>,
    pub profile: Option<Value>,
    pub research_settings: Option<Settings>,
    pub sample_seconds: Option<u32>,
    pub runtime: Option<crate::market::policy::Runtime>,
    pub prefer_existing: bool,
    pub prefer_recent: bool,
    pub lookup_only: bool,
    pub all_history: bool,
    pub rolling_snapshot: bool,
}

/// This choice belongs to an immutable launch, never to a saved strategy.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SignalSource {
    #[default]
    Account,
    Strategy,
    Gate,
    Bitget,
    Okx,
    Binance,
}
impl From<crate::exchange::venue::Venue> for SignalSource {
    fn from(venue: crate::exchange::venue::Venue) -> Self {
        use crate::exchange::venue::Venue;
        match venue {
            Venue::Gate => Self::Gate,
            Venue::Okx => Self::Okx,
            Venue::Bitget => Self::Bitget,
            Venue::Binance => Self::Binance,
        }
    }
}
impl SignalSource {
    pub(crate) fn venue(self) -> Option<&'static str> {
        match self {
            Self::Gate => Some("gate"),
            Self::Bitget => Some("bitget"),
            Self::Okx => Some("okx"),
            Self::Binance => Some("binance"),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Research {
    /// Only the server resolves a route plan. Old snapshots, dedicated
    /// archives and other offline datasets keep their original behaviour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_sources: Option<super::feeds::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_sources: Option<crate::market::sources::DataSources>,
    /// Resolved market group, frozen independently of future edits and
    /// never used for order routing or for replacing a missing price.
    #[serde(default, skip_serializing_if = "MarketGroup::is_empty")]
    pub aggregate_exchanges: MarketGroup,
    /// Bound by the server, never supplied in a launch request. A live model
    /// graph cannot silently follow a replaced dataset after review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_version: Option<String>,
    /// Explicit on new signal runs. Older frozen runs predate source
    /// selection and must keep their dataset's auxiliary markets and hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_source: Option<SignalSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::market::policy::Runtime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback: Option<crate::market::policy::Playback>,
    /// Compatibility with clients that used a numeric intrabar interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation_ms: Option<u32>,
    #[serde(default = "gate")]
    pub exchange: String,
    pub profile: Value,
    pub revision: Option<u64>,
    pub symbol: String,
    pub start: String,
    pub end: String,
    pub research_settings: Settings,
    pub sample_seconds: u32,
    pub source: String,
    pub rolling_snapshot: bool,
    pub from: i64,
    pub until: i64,
}

fn gate() -> String {
    "gate".into()
}

pub fn parse(s: &str) -> Result<i64> {
    // GateQuant's date picker abbreviates exactly 00:00 UTC as YYYY-MM-DD.
    let time = if s.len() == 10 {
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")?
            .and_hms_opt(0, 0, 0)
            .context("日期无效")?
    } else if s.len() == 19 {
        let ts =
            NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").context("回测秒级时间无效")?;
        ensure!(
            ts.and_utc().timestamp_subsec_nanos() == 0,
            "回测时间不可包含闰秒"
        );
        ts
    } else {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
            .context("回测时间应为 UTC 日期、分钟或秒")?
    };
    Ok(time.and_utc().timestamp())
}
pub(super) fn readable(at: i64) -> String {
    DateTime::<Utc>::from_timestamp(at, 0).map_or_else(
        || at.to_string(),
        |t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
    )
}

fn ceil(at: i64, step: i64) -> i64 {
    ((at + step - 1) / step) * step
}

pub(crate) fn public_step(venue: &str, step: u32) -> u32 {
    step.max(if venue == "gate" { 10 } else { 60 })
}
fn minute_grid(step: u32) -> i64 {
    let (mut a, mut b) = (60, i64::from(step));
    while b > 0 {
        (a, b) = (b, a % b);
    }
    60 / a * i64::from(step)
}

pub(crate) fn input_stamp(at: i64) -> Result<String> {
    Ok(DateTime::<Utc>::from_timestamp(at, 0)
        .context("超出日期范围")?
        .format(if at % 60 == 0 {
            "%Y-%m-%dT%H:%M"
        } else {
            "%Y-%m-%dT%H:%M:%S"
        })
        .to_string())
}

/// Only new historical requests get this default. Restored reports and
/// direct execution use their frozen or original simulation parameters.
pub(super) const HISTORY_CAPITAL: f64 = 10.;

impl Research {
    pub(crate) fn trade_archive(&self) -> Option<&str> {
        let (id, hash) = self.source.strip_prefix("ticks-")?.rsplit_once('-')?;
        (crate::domain::valid_id(id)
            && hash.len() == 64
            && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .then_some(id)
    }
    pub(crate) fn frozen_events(&self) -> bool {
        self.trade_archive().is_some()
            || self.source.starts_with("derived-")
            || self.source == super::calibrated::SOURCE
    }
    pub(super) fn ordered(&self) -> bool {
        if self.custom_bars() {
            return false;
        }
        self.source == "public"
            && self.signal_version.is_none()
            && (self.runtime.is_some()
                || self.signal_exchange() != self.exchange
                || !super::calibration::feed::native(&self.exchange, self.sample_seconds))
    }
    /// Historical reports can still be replayed exactly. Only switch their
    /// *subsequent* real-time stream when an ordered input is necessary.
    pub(super) fn requires_prints(&self) -> bool {
        self.runtime.is_some_and(|r| {
            r.evaluation.intrabar() || r.matching == crate::market::policy::Matching::Trades
        }) || self.signal_exchange() != self.exchange
            || (!self.exchange.is_empty()
                && !super::calibration::feed::native(&self.exchange, self.sample_seconds))
    }
    pub(crate) fn signal_mode(&self) -> SignalSource {
        self.signal_source
            .unwrap_or(if self.signal_version.is_some() {
                SignalSource::Strategy
            } else {
                SignalSource::Account
            })
    }
    pub(crate) fn signal_exchange(&self) -> &str {
        match self.signal_mode() {
            SignalSource::Account => &self.exchange,
            SignalSource::Strategy => self.profile["projection"]["context"]["venue"]
                .as_str()
                .unwrap_or(&self.exchange),
            SignalSource::Gate => "gate",
            SignalSource::Bitget => "bitget",
            SignalSource::Okx => "okx",
            SignalSource::Binance => "binance",
        }
    }
    /// Resolve only after the account has been selected. An explicitly
    /// pinned signal can be different from the account's execution venue.
    pub(crate) fn bind_exchange(&mut self, exchange: String) -> Result<()> {
        self.exchange = exchange;
        if !self.aggregate_exchanges.is_empty() {
            let primary = self.signal_exchange().parse::<Venue>()?;
            self.aggregate_exchanges.remove(&primary);
        }
        Ok(())
    }
    pub(crate) fn custom_bars(&self) -> bool {
        self.data_sources.as_ref().is_some_and(|s| s.custom_bars())
    }
    pub(crate) fn selected(&self) -> Result<crate::market::sources::Resolved> {
        crate::market::sources::Resolved::from_input(
            self.data_sources.as_ref(),
            self.exchange.parse()?,
            self.signal_exchange().parse()?,
            &self.aggregate_exchanges,
        )
    }
    pub(crate) fn market_label(&self) -> String {
        if self.data_sources.is_none() {
            let primary = self.signal_exchange();
            return std::iter::once(primary)
                .chain(
                    self.aggregate_exchanges
                        .iter()
                        .map(|v| v.id())
                        .filter(|id| *id != primary),
                )
                .collect::<Vec<_>>()
                .join(" + ");
        }
        self.selected()
            .map(|r| crate::market::sources::Resolved::label(&r.open_interest))
            .unwrap_or_else(|_| self.signal_exchange().to_owned())
    }
    pub(crate) fn source_summary(&self) -> Value {
        if self.source != "public" || self.exchange.is_empty() {
            return Value::Null;
        }
        self.selected()
            .map(|s| serde_json::json!(s))
            .unwrap_or(Value::Null)
    }
    pub(crate) fn execution_clock(
        &self,
        strategy: &crate::strategy::Strategy,
    ) -> crate::market::policy::Runtime {
        use crate::market::policy::{Evaluation as E, Matching as M};
        let precise = self.signal_version.is_some();
        let old = match self.evaluation_ms {
            Some(20) => E::Ms20,
            Some(200) => E::Ms200,
            _ if precise => E::Close,
            _ => E::Ms200,
        };
        let mut runtime = self
            .runtime
            .unwrap_or_default()
            .resolve(old, if precise { M::Trades } else { M::Bars });
        if self.runtime.is_none_or(|r| r.evaluation == E::Auto)
            && (self.custom_bars()
                || self.source != "public"
                || strategy.timing != crate::strategy::Timing::Intrabar)
        {
            runtime.evaluation = E::Close;
        }
        runtime
    }

    pub async fn resolve(
        db: &Store,
        a: &Access,
        source: &Source,
        mut request: Request,
        now: i64,
    ) -> Result<Self> {
        let until = parse(&request.end)?;
        if let Some(mode) = request.signal_source {
            ensure!(
                !matches!(mode, SignalSource::Account | SignalSource::Strategy),
                "历史行情请选择交易所或使用当前归档"
            );
            ensure!(
                request
                    .exchange
                    .as_deref()
                    .is_none_or(|v| Some(v) == mode.venue()),
                "回测的信号来源和历史行情平台不一致"
            );
        }
        ensure!(
            until > 0 && until <= now,
            "结束时间必须是已经收盘的历史时间"
        );
        let profile = match (request.strategy_id.take(), request.profile.take()) {
            (Some(id), None) => {
                let catalog = Catalog::load(db, a, None).await?;
                ensure!(
                    request.revision == Some(catalog.revision),
                    "策略库已更新，请刷新后再试"
                );
                catalog.find(&id).context("未找到该策略")?.clone()
            }
            (None, Some(row)) => row,
            _ => bail!("请选择已保存策略或传入一份草稿"),
        };
        ensure!(
            serde_json::to_vec(&profile)?.len() <= 262144,
            "策略草稿过大"
        );
        let (data_sources, mut aggregate_exchanges) = super::profile::selection(
            &profile,
            request.data_sources.take(),
            request.aggregate_exchanges.take(),
        )?;
        if data_sources.is_some() {
            ensure!(
                (matches!(source, Source::Public) || request.signal_source.is_some())
                    && !request.require_daily
                    && request.trade_archive.is_none()
                    && !request.workspace_snapshot
                    && !super::calibration::selected(&profile)
                    && !super::calibrated::selected(&profile),
                "独立行情需要普通策略和公开行情，固定归档不能更换数据源"
            );
        }
        ensure!(
            aggregate_exchanges.is_empty()
                || ((matches!(source, Source::Public) || request.signal_source.is_some())
                    && !request.require_daily
                    && request.trade_archive.is_none()
                    && !request.workspace_snapshot),
            "行情聚合需要公开行情，不能混用示例、日档或本地快照"
        );
        ensure!(
            aggregate_exchanges.is_empty()
                || (!super::calibration::selected(&profile)
                    && !super::calibrated::selected(&profile)),
            "已绑定信号模型的策略不能更改聚合行情"
        );
        if request.workspace_snapshot {
            ensure!(
                super::calibration::selected(&profile)
                    && request.signal_source.is_none()
                    && request.trade_archive.is_none(),
                "原始快照不能与其他行情源一起使用"
            );
        }
        if request.trade_archive.is_some() {
            ensure!(
                !super::calibrated::selected(&profile) && !super::calibration::selected(&profile),
                "该策略已绑定模型及行情版本，请通过工作区行情选项读取"
            );
            return super::calibration::tape::resolve(db, &a.workspace, profile, request, until);
        }
        if super::calibration::selected(&profile) {
            let c = super::calibration::compile(&profile)?;
            let opts = &c.profile.execution_modules;
            let mut settings = request.research_settings.unwrap_or_default();
            settings
                .initial_usdt
                .get_or_insert(opts.costs.simulation.capital);
            let from = if request.all_history {
                0
            } else {
                parse(&request.start)?
            };
            let mut run = Self {
                market_sources: None,
                data_sources: None,
                aggregate_exchanges: Default::default(),
                exchange: request
                    .signal_source
                    .and_then(SignalSource::venue)
                    .map(str::to_owned)
                    .or(request.exchange)
                    .unwrap_or_else(|| opts.context.venue.clone()),
                symbol: request.symbol,
                profile,
                revision: request.revision,
                start: request.start,
                end: request.end,
                research_settings: settings,
                sample_seconds: request.sample_seconds.unwrap_or(opts.context.interval),
                source: String::new(),
                rolling_snapshot: request.rolling_snapshot,
                signal_version: None,
                signal_source: request.signal_source,
                playback: None,
                runtime: request.runtime,
                evaluation_ms: None,
                from,
                until,
            };
            super::calibration::resolve(
                db,
                &a.workspace,
                c,
                &mut run,
                request.all_history,
                request.workspace_snapshot,
                now,
            )
            .await?;
            return Ok(run);
        }
        if super::calibrated::selected(&profile) {
            ensure!(
                request.signal_source.is_none()
                    && request.runtime.is_none_or(|r| r == Default::default()),
                "旧版指令快照不可变，请使用策略组件重新生成信号后切换行情和时钟"
            );
            let selected = super::calibrated::parse(&profile)?;
            let cfg = &selected.execution_modules;
            let mut settings = request.research_settings.unwrap_or_default();
            settings
                .initial_usdt
                .get_or_insert(cfg.costs.simulation.capital);
            let from = if request.all_history {
                cfg.calibrated.start
            } else {
                parse(&request.start)?
            };
            let mut run = Self {
                market_sources: None,
                data_sources: None,
                aggregate_exchanges: Default::default(),
                exchange: request
                    .exchange
                    .unwrap_or_else(|| cfg.context.venue.clone()),
                profile,
                revision: request.revision,
                symbol: request.symbol,
                start: request.start,
                end: request.end,
                research_settings: settings,
                sample_seconds: request.sample_seconds.unwrap_or(cfg.context.interval),
                source: String::new(),
                rolling_snapshot: request.rolling_snapshot,
                signal_version: None,
                signal_source: Default::default(),
                playback: None,
                runtime: request.runtime,
                evaluation_ms: None,
                from,
                until,
            };
            super::calibrated::resolve(&mut run, request.all_history, now)?;
            return Ok(run);
        }
        let source = if request.signal_source.is_some() {
            &Source::Public
        } else {
            source
        };
        let exchange = source.venue(
            request
                .signal_source
                .and_then(SignalSource::venue)
                .or(request.exchange.as_deref()),
        )?;
        let step = match source {
            Source::File { archive, .. } => archive.interval_secs,
            Source::Sample => request.sample_seconds.unwrap_or(10),
            Source::Public => request.sample_seconds.unwrap_or(60),
        };
        ensure!(
            step > 0
                && (matches!(source, Source::File { .. })
                    || crate::market::policy::SAMPLES.contains(&step)),
            "不支持这个历史采样周期"
        );
        let requested = request.sample_seconds.unwrap_or(step);
        let step = match source {
            Source::Public => public_step(&exchange, step),
            Source::Sample if step < 10 => 10,
            _ => step,
        };
        let from = if request.all_history {
            0
        } else {
            parse(&request.start)?
        };
        let mut settings = request.research_settings.unwrap_or_default();
        settings.initial_usdt.get_or_insert(HISTORY_CAPITAL);
        if !aggregate_exchanges.is_empty() {
            aggregate_exchanges.remove(&exchange.parse::<Venue>()?);
        }
        let mut run = Self {
            market_sources: None,
            data_sources,
            aggregate_exchanges,
            exchange,
            profile,
            revision: request.revision,
            symbol: request.symbol,
            start: request.start,
            end: request.end,
            research_settings: settings,
            sample_seconds: step,
            source: source.key().into(),
            rolling_snapshot: request.rolling_snapshot,
            signal_version: None,
            signal_source: Default::default(),
            playback: None,
            runtime: request.runtime,
            evaluation_ms: None,
            from,
            until,
        };
        let routes = super::feeds::Plan::research(db, &run, false).await?;
        run.market_sources = routes.binding();
        if request.all_history {
            let (plan, _) = run.compile()?;
            let (earliest, latest) = routes.scope(run.coverage(source, &plan, now, true)).await?;
            // Local archives can have grids that the calendar cannot represent.
            let grid = if matches!(source, Source::File { .. }) {
                minute_grid(step)
            } else {
                i64::from(step)
            };
            run.from = ceil(earliest, grid);
            run.until = until.min(latest) / grid * grid;
            run.start = input_stamp(run.from)?;
            run.end = input_stamp(run.until)?;
        }
        let (first, last) = source.range(now);
        ensure!(
            run.from >= first && run.until <= last && run.until > run.from,
            "请选择 {} 至 {} 内的有效区间",
            readable(first),
            readable(last)
        );
        ensure!(
            run.from % i64::from(step) == 0 && run.until % i64::from(step) == 0,
            "时间范围须与 {step} 秒行情对齐"
        );
        run.playback = Some(crate::market::policy::Playback::bars(
            run.runtime,
            requested,
            step,
            run.until - run.from,
        ));
        Ok(run)
    }

    async fn coverage(
        &self,
        source: &Source,
        plan: &Plan,
        now: i64,
        discover: bool,
    ) -> Result<(i64, i64)> {
        let (mut first, mut last) = source.range(now);
        if let Source::Public = source {
            let venue = self.exchange.parse()?;
            let mut symbols = vec![self.symbol.as_str()];
            if let Some((symbol, _)) = plan.strategy.cross_market() {
                symbols.push(symbol);
            }
            for symbol in symbols {
                let search = discover || venue == crate::exchange::venue::Venue::Bitget;
                if let Some(t) = super::contracts::listed_at(venue, symbol, search).await? {
                    first = first.max(t);
                }
            }
            if self.custom_bars() {
                for market in self.selected()?.candles() {
                    if market != venue
                        && let Some(t) = super::contracts::listed_at(
                            market,
                            &self.symbol,
                            discover || market == Venue::Bitget,
                        )
                        .await?
                    {
                        first = first.max(t);
                    }
                }
            }
            if discover && let Some(delay) = plan.library.interest_delays().max() {
                let (limiting, at) =
                    super::interest::earliest(&self.selected()?.open_interest, &self.symbol, now)
                        .await?;
                // first() rounds the warm-up start down to the strategy
                // period. The reader then asks for the next 5m close minus
                // the longest lag. Invert both clocks for calendar discovery.
                let period = i64::from(plan.strategy.period_secs);
                let seed = ceil(at + i64::from(delay) - super::interest::STEP, period);
                first = first.max(seed + Self::warmup_seconds(plan));
                ensure!(
                    first < last,
                    "{} 持仓量可用起点为 {}，历史不足以覆盖策略预热期（{} 根主周期）。请调整行情来源或使用离线快照",
                    limiting.id(),
                    readable(at),
                    plan.warmup_secs.div_ceil(period as usize)
                );
            }
            // Linked series consume closed five-minute candles, without
            // introducing prices from before either contract was available.
            if plan.strategy.cross_market().is_some() {
                first = ceil(first, 300);
            }
        }
        if discover
            && let Some(event) = plan
                .strategy
                .events
                .as_ref()
                .and_then(|e| e.factors.as_ref())
        {
            first = first.max(event.from);
            last = last.min(event.until);
        }
        ensure!(first < last, "所选合约与策略没有共同可用的历史区间");
        Ok((first, last))
    }

    pub(super) async fn research_first(&self, source: &Source, plan: &Plan) -> Result<i64> {
        let first = self.first(source, plan)?;
        if !matches!(source, Source::Public) {
            return Ok(first);
        }
        let (listed, _) = self.coverage(source, plan, self.until, false).await?;
        let earliest = ceil(listed, i64::from(self.sample_seconds));
        ensure!(
            self.from >= earliest,
            "所选合约共同起点为 {}，请选择「全部历史」或调整开始时间",
            readable(earliest)
        );
        Ok(first.max(earliest))
    }

    pub(crate) fn uses_public_history(&self) -> bool {
        self.source == "public"
            || (self.source.starts_with("derived-") && self.signal_source.is_some())
    }

    pub fn key(&self) -> Result<String> {
        let base = (
            &self.exchange,
            &self.profile,
            &self.symbol,
            self.from,
            self.until,
            &self.research_settings,
            self.sample_seconds,
            &self.source,
        );
        // The same exchange may be a frozen local archive or a public feed.
        // Preserve historical keys for requests that predate both overrides.
        let requested = self.playback.map(|p| p.requested_seconds);
        // Gate shifts its retention boundaries as the task runs. The
        // automatically chosen mark schedule belongs to the frozen tape,
        // not the user's request. Otherwise identical fixed windows stop
        // matching every hour, even while their first run is still active.
        let marks = self.playback.and_then(|p| p.marks).filter(|_| {
            !(self.exchange == "gate"
                && self.uses_public_history()
                && self.source.starts_with("derived-"))
        });
        let key = if self.signal_source.is_some()
            || self.runtime.is_some()
            || requested.is_some_and(|s| s != self.sample_seconds)
        {
            fingerprint(&(base, self.signal_source, self.runtime, requested, marks))
        } else {
            fingerprint(&base)
        }?;
        // Previous ordinary public reports could mix replacement candles
        // with a single venue's contract statistics. Keep them viewable but
        // never reuse them as a native-price run.
        let key = if self.source == "public"
            && self.profile.get("rules").is_some()
            && self
                .compile()
                .is_ok_and(|(p, _)| p.library.uses_open_interest())
        {
            fingerprint(&(key, "contract-prices-v1", &self.aggregate_exchanges))?
        } else if self.aggregate_exchanges.is_empty() {
            key
        } else {
            fingerprint(&(key, "aggregate_exchanges", &self.aggregate_exchanges))?
        };
        let key = if let Some(plan) = &self.data_sources {
            fingerprint(&(key, "data-sources-v1", plan))?
        } else {
            key
        };
        let key = if let Some(binding) = &self.market_sources {
            fingerprint(&(key, binding.key()))?
        } else {
            key
        };
        // Rotate only public inputs. Explicit local snapshots and historical
        // reports remain usable with their original provenance.
        if self.uses_public_history() {
            return super::history::public_key(
                key,
                &self.exchange,
                self.sample_seconds,
                self.from,
                self.until,
            );
        }
        Ok(key)
    }

    /// Launch metadata only. The regular bar engine still rejects frozen
    /// instruction sets and projected recipes, so neither can be accidentally
    /// executed as its unfiltered trigger strategy.
    pub(crate) fn execution(&self) -> Result<(Plan, crate::config::Simulation)> {
        if super::calibration::selected(&self.profile) {
            let c = super::calibration::online::program(self)?;
            let cfg = c.profile.execution_modules;
            let mut plan = c.plan;
            plan.strategy.risk.max_notional_usdt = Some(cfg.context.cap);
            plan.strategy.leverage = cfg.context.leverage;
            return Ok((plan, cfg.costs.simulation));
        }
        ensure!(self.signal_version.is_none(), "实时信号与策略不匹配");
        let compiled = self.compile()?;
        super::interest::supported(self.source == "public", &compiled.0.library)?;
        Ok(compiled)
    }

    pub(crate) fn exchange_block(&self, s: &crate::strategy::Strategy) -> Option<&'static str> {
        if self.signal_version.is_some() && super::calibration::selected(&self.profile) {
            // A compiled reference supplies an absolute stop on each side.
            // A missing/invalid stop cannot admit an order in the flow.
            if s.events.is_some() || !s.references.is_empty() {
                return Some("精细撮合需要可连续跟随的实时信号");
            }
            return None;
        }
        super::connected::strategy_block(s)
    }

    pub fn compile(&self) -> Result<(Plan, crate::config::Simulation)> {
        let (plan, simulation) =
            super::profile::compile(&self.profile, &self.symbol, &self.research_settings)?;
        plan.validate_interval(self.sample_seconds)?;
        if let Some(s) = &self.data_sources {
            s.validate()?;
            ensure!(
                self.source == "public" && self.aggregate_exchanges.is_empty(),
                "独立数据源只用于公开行情"
            );
            ensure!(
                !s.custom_interest() || plan.library.uses_open_interest(),
                "该策略没有使用持仓量"
            );
            ensure!(
                s.price.is_none() || self.signal_mode() == SignalSource::Account,
                "已指定策略价格来源，请将运行市场设为跟随账户"
            );
            if self.custom_bars() {
                ensure!(
                    matches!(self.sample_seconds, 60 | 300)
                        && !self.requires_prints()
                        && self.evaluation_ms.is_none()
                        && self.signal_mode() == SignalSource::Account,
                    "自定义信号价格或成交量请选择 1 或 5 分钟、收盘评估和 K 线撮合，成交市场跟随账户"
                );
            }
        }
        Ok((plan, simulation))
    }

    fn warmup_seconds(plan: &Plan) -> i64 {
        let period = i64::from(plan.strategy.period_secs);
        (plan.warmup_secs as i64).max(period) + period
    }

    pub(crate) fn first(&self, source: &Source, plan: &Plan) -> Result<i64> {
        let period = i64::from(plan.strategy.period_secs);
        let warm = Self::warmup_seconds(plan);
        let (earliest, end) = source.range(self.until);
        ensure!(
            self.from >= earliest && self.until <= end,
            "行情可用区间为 {} 至 {}",
            readable(earliest),
            readable(end)
        );
        let first = ((self.from - warm) / period * period).max(earliest);
        ensure!(first < self.until, "缺少历史行情");
        Ok(first)
    }

    /// Build one signal-market snapshot for charts, history and activation.
    /// Only research may use the candle cache and record replacements.
    /// Quantity and linked clocks start before the compressed warm-up.
    pub(crate) async fn seed_data(
        &self,
        source: &Source,
        plan: &Plan,
        inst: &crate::domain::Instrument,
        cache: Option<&super::history::cache::Cache>,
    ) -> Result<(i64, Dataset)> {
        let start = if cache.is_some() {
            self.research_first(source, plan).await?
        } else {
            self.first(source, plan)?
        };
        let group = if plan.library.uses_open_interest() {
            self.selected()?.open_interest
        } else {
            Default::default()
        };
        let open_interest = super::interest::collect(
            source,
            inst,
            &plan.library,
            &group,
            start,
            self.until,
            cache,
        )
        .await?;
        let mut replacements = vec![];
        let (first, warmup_5m) = self
            .warmup_from(
                source,
                plan,
                inst,
                start,
                cache.map(|c| (c, &mut replacements)),
            )
            .await?;
        let signal_bars = if self.custom_bars() {
            Box::pin(super::inputs::load(
                &self.selected()?,
                &self.symbol,
                self.sample_seconds,
                first,
                self.until,
                cache,
            ))
            .await?
        } else {
            vec![]
        };
        let cross = super::cross::collect_research(
            source,
            inst,
            &plan.strategy,
            start,
            self.until,
            cache.map(|c| (c, &mut replacements)),
        )
        .await?;
        Ok((
            first,
            Dataset {
                signal_bars: signal_bars.into(),
                data_sources: self.data_sources.clone(),
                aggregate_exchanges: self.aggregate_exchanges.clone(),
                open_interest,
                ordered: None,
                replacements,
                cross,
                version: format!(
                    "{} / {}s / {}",
                    inst.exchange, self.sample_seconds, self.until
                ),
                interval_secs: self.sample_seconds,
                bars: vec![],
                events: vec![],
                references: Default::default(),
                archive: None,
                trade_from: Some(self.from),
                warmup_5m,
            },
        ))
    }
    async fn warmup_from(
        &self,
        source: &Source,
        plan: &Plan,
        inst: &crate::domain::Instrument,
        first: i64,
        research: Option<(
            &super::history::cache::Cache,
            &mut Vec<crate::market::archive::Replacement>,
        )>,
    ) -> Result<(i64, Vec<Bar>)> {
        if !matches!(source, Source::Public)
            || first % 300 != 0
            || plan.strategy.events.is_some()
            || self.sample_seconds >= 300
            || !plan.strategy.period_secs.is_multiple_of(300)
            || plan.periods.iter().any(|p| !p.is_multiple_of(300))
        {
            return Ok((first, vec![]));
        }
        let extra = plan
            .strategy
            .execution
            .as_ref()
            .and_then(|e| e.confirmation.as_ref())
            .map_or(0, |c| i64::from(c.confirmation_minutes + 1) * 60);
        let boundary = (self.from - extra) / 300 * 300;
        if first >= boundary {
            return Ok((first, vec![]));
        }
        if self.custom_bars() {
            let bars = Box::pin(super::inputs::load(
                &self.selected()?,
                &self.symbol,
                300,
                first,
                boundary,
                research.map(|(c, _)| c),
            ))
            .await?;
            return Ok((boundary, bars));
        }
        let bars = match research {
            Some((cache, changes)) => {
                let mut cursor = first;
                let mut bars = vec![];
                while cursor < boundary {
                    let hi = super::history::next_month(cursor)?.min(boundary);
                    bars.extend(cache.bars(inst, 300, cursor, hi, changes).await?.0);
                    cursor = hi;
                }
                Ok(bars)
            }
            None => quotes::bars(inst, 300, first, boundary).await,
        }
        .context("读取预热期 5 分钟行情失败")?;
        check_range(&bars, 300, first, boundary).context("预热期行情不完整")?;
        Ok((boundary, bars))
    }
    pub(crate) async fn research_basis(
        &self,
        db: &Store,
        a: &Access,
        plan: &Plan,
    ) -> Result<Option<crate::backtest::Basis>> {
        let basis = match (&plan.strategy.sizing, &self.research_settings.basis_id) {
            (
                crate::strategy::Sizing::Historical { .. }
                | crate::strategy::Sizing::Settled { .. },
                id,
            ) => {
                let id = id
                    .as_deref()
                    .context("请在更多设置中选取同策略的已完成回测作为凯利样本")?;
                let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0 AND source=?)")
                    .bind(&a.workspace).bind(id).bind(&self.source).fetch_one(&db.app).await?;
                ensure!(ok, "样本须来自本工作区的同一行情源");
                Some(db.basis(a, id).await?)
            }
            (_, Some(_)) => bail!("当前仓位算法无需回测样本"),
            (_, None) => None,
        };
        Ok(basis)
    }
    pub async fn prepare(&self, db: &Store, a: &Access, source: Source) -> Result<Job> {
        self.prepare_tracked(db, a, source, &Preparation::default())
            .await
    }

    pub(crate) async fn prepare_tracked(
        &self,
        db: &Store,
        a: &Access,
        source: Source,
        progress: &Preparation,
    ) -> Result<Job> {
        let routes = super::feeds::Plan::pinned(db, self, false).await?;
        let mut job = routes
            .scope(Box::pin(self.prepare_scoped(db, a, source, progress)))
            .await?;
        if let Some(tag) = routes.interest_tag() {
            super::feeds::merge_interest_tag(&mut job.data.version, &tag);
        }
        Ok(job)
    }

    async fn prepare_scoped(
        &self,
        db: &Store,
        a: &Access,
        source: Source,
        progress: &Preparation,
    ) -> Result<Job> {
        let (plan, simulation) = self.compile()?;
        super::interest::supported(matches!(source, Source::Public), &plan.library)?;
        if let Some(tape) = plan
            .strategy
            .events
            .as_ref()
            .and_then(|x| x.factors.as_ref())
        {
            ensure!(
                self.from >= tape.from && self.until <= tape.until,
                "回测区间超出事件共同覆盖范围，须在 {} 至 {} 内。也可导入有首次可见时间的历史事件。",
                readable(tape.from),
                readable(tape.until)
            );
        }
        let basis = self.research_basis(db, a, &plan).await?;
        if progress.scratch().is_none()
            && let Some((instrument, data)) = self.prepared_market(db, a, &source, &plan).await?
        {
            progress.add(
                ((self.until - self.from) / i64::from(self.sample_seconds)) as u64,
                0,
            );
            return Ok(Job {
                format: JOB_FORMAT.to_owned(),
                instrument,
                strategy: plan.strategy,
                simulation,
                data,
                basis,
            });
        }
        progress.phase("loading");
        let inst = source.instrument(&self.exchange, &self.symbol).await?;
        let cache = if matches!(source, Source::Public) {
            Some(
                super::history::cache::Cache::open(db, a)
                    .await?
                    .with_native_prices(plan.library.uses_open_interest() || self.custom_bars()),
            )
        } else {
            None
        };
        let (first, mut data) = self
            .seed_data(&source, &plan, &inst, cache.as_ref())
            .await?;
        let step = self.sample_seconds;
        let until = self.until;
        if first < self.from {
            let total = ((until - first) / i64::from(step)) as u64;
            progress.activity("读取 K 线（含预热）", 0, total);
        }
        let input = super::tape::Freeze {
            store: db,
            access: a,
            progress,
            cache: cache.as_ref(),
        };
        let meta = source.freeze(input, &inst, step, first, until).await?;
        ensure!(
            meta.from == first + i64::from(step) && meta.to == until,
            "归档没有覆盖整个回测区间"
        );
        data.replacements.extend(meta.replacements);
        super::history::cache::coalesce(&mut data.replacements);
        data.version = format!("{} / {}s / {}", inst.exchange, step, &meta.id[..12]);
        data.archive = Some(meta.id);
        if self.custom_bars() {
            let root = progress
                .scratch()
                .map(|p| p.to_owned())
                .unwrap_or_else(|| db.workspace(&a.workspace))
                .join("inputs");
            let store = db.clone();
            let contract = inst.clone();
            data = tokio::task::spawn_blocking(move || -> Result<Dataset> {
                let _guard = store.write_guard()?;
                data.signal_bars.freeze(&root, &contract, step)?;
                Ok(data)
            })
            .await??;
        }
        Ok(Job {
            format: JOB_FORMAT.to_owned(),
            instrument: inst,
            strategy: plan.strategy,
            simulation,
            data,
            basis,
        })
    }

    pub(crate) async fn matching(&self, db: &Store, a: &Access) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("SELECT j.id FROM desk_runs d JOIN jobs j ON j.id=d.job_id AND j.workspace=d.workspace
            WHERE d.workspace=? AND d.request_key=? AND d.hidden=0 AND j.status IN ('completed','running','queued')
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)
            ORDER BY j.created DESC,j.rowid DESC LIMIT 1").bind(&a.workspace).bind(self.key()?).fetch_optional(&db.app).await?)
    }

    // A sizing override, another entry formula or a changed initial balance
    // cannot affect a fully verified tape with identical warm-up requirements.
    fn input_shape(&self, source: &Source, plan: &Plan) -> Result<String> {
        let s = &plan.strategy;
        let peer = s.cross_market();
        let confirmation = s
            .execution
            .as_ref()
            .and_then(|x| x.confirmation.as_ref())
            .map(|x| x.confirmation_minutes);
        fingerprint(&(
            self.first(source, plan)?,
            s.period_secs,
            &plan.periods,
            s.events.is_some(),
            plan.library.interest_delays().collect::<Vec<_>>(),
            confirmation,
            peer,
        ))
    }

    async fn prepared_market(
        &self,
        db: &Store,
        a: &Access,
        source: &Source,
        plan: &Plan,
    ) -> Result<Option<(crate::domain::Instrument, Dataset)>> {
        let shape = self.input_shape(source, plan)?;
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT d.job_id,d.metadata,d.request_key FROM desk_runs d
            JOIN jobs j ON j.id=d.job_id AND j.workspace=d.workspace
            LEFT JOIN desk_market_jobs m ON m.job_id=j.id
            WHERE d.workspace=? AND d.source=? AND d.hidden=0 AND m.phase IS NULL
            AND j.status IN ('completed','running','queued')
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)
            AND json_extract(d.metadata,'$.symbol')=?
            AND coalesce(json_extract(d.metadata,'$.exchange'),'gate')=?
            AND json_extract(d.metadata,'$.sample_seconds')=?
            AND json_extract(d.metadata,'$.from')=? AND json_extract(d.metadata,'$.until')=?
            ORDER BY j.created DESC,j.rowid DESC LIMIT 12",
        )
        .bind(&a.workspace)
        .bind(&self.source)
        .bind(&self.symbol)
        .bind(&self.exchange)
        .bind(self.sample_seconds)
        .bind(self.from)
        .bind(self.until)
        .fetch_all(&db.app)
        .await?;
        for (id, raw, stored_key) in rows {
            let prior = super::report::decode(&raw)?;
            if matches!(source, Source::Public) && prior.key()? != stored_key {
                continue;
            }
            let Ok((p, _)) = prior.compile() else {
                continue;
            };
            if prior.market_sources != self.market_sources
                || prior.data_sources != self.data_sources
                || prior.aggregate_exchanges != self.aggregate_exchanges
                || prior.input_shape(source, &p)? != shape
            {
                continue;
            }
            let old = db.job_snapshot(a, &id).await?;
            if old.data.data_sources != self.data_sources
                || old.data.aggregate_exchanges != self.aggregate_exchanges
                || plan.library.uses_open_interest() == old.data.open_interest.is_empty()
            {
                continue;
            }
            if matches!(source, Source::Public)
                && ((!old.data.open_interest.is_empty() && !old.data.replacements.is_empty())
                    || old.data.replacements.iter().any(|r| r.legacy_aggregation()))
            {
                continue;
            }
            ensure!(
                old.instrument.exchange == self.exchange
                    && old.instrument.symbol == self.symbol
                    && old.data.interval_secs == self.sample_seconds
                    && old.data.trade_from == Some(self.from)
                    && old.data.archive.is_some(),
                "已准备行情与任务不一致"
            );
            return Ok(Some((old.instrument, old.data)));
        }
        Ok(None)
    }

    pub(super) async fn submit_prepared(self, db: &Store, a: &Access, job: Job) -> Result<String> {
        let key = self.key()?;
        let record = RunRecord {
            key: if self.uses_public_history()
                && job.data.replacements.iter().any(|r| r.legacy_aggregation())
            {
                fingerprint(&("legacy-aggregation", key))?
            } else {
                key
            },
            source: self.source.clone(),
            metadata: serde_json::to_string(&self)?,
        };
        db.submit_research(a, job, record).await
    }
}

pub(crate) fn check_range(rows: &[Bar], step: u32, start: i64, end: i64) -> Result<()> {
    let mut at = start;
    for b in rows {
        ensure!(
            b.ts == at + i64::from(step),
            "{} 缺少连续的 {step} 秒 K 线，请更换周期或导入完整归档",
            readable(at)
        );
        at = b.ts;
    }
    ensure!(
        at == end,
        "行情仅覆盖至 {}，请选择已收盘的结束时间",
        readable(at)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_groups_are_isolated_from_unaggregated_public_history() -> Result<()> {
        let mut run: Research = serde_json::from_value(json!({
            "exchange":"binance","profile":{},"symbol":"ETH_USDT","start":"","end":"",
            "from":1766854800,"until":1766941200,"sample_seconds":60,
            "source":"public","research_settings":{},"rolling_snapshot":false
        }))?;
        let plain = run.key()?;
        assert!(
            serde_json::to_value(&run)?
                .get("aggregate_exchanges")
                .is_none()
        );
        run.aggregate_exchanges.insert(Venue::Gate);
        assert_ne!(run.key()?, plain);
        let key = run.key()?;
        run.select_daily_history(1767200400)?;
        assert!(!run.binance_daily());
        let copy: Research = serde_json::from_slice(&serde_json::to_vec(&run)?)?;
        assert_eq!(copy.key()?, key);
        assert_eq!(copy.market_label(), "binance + gate");
        run.bind_exchange("gate".into())?;
        assert!(run.aggregate_exchanges.is_empty());
        assert_eq!(run.market_label(), "gate");
        run.signal_source = Some(SignalSource::Binance);
        run.aggregate_exchanges = [Venue::Gate, Venue::Binance].into_iter().collect();
        run.bind_exchange("gate".into())?;
        assert_eq!(run.market_label(), "binance + gate");
        assert_eq!(run.aggregate_exchanges, MarketGroup::from([Venue::Gate]));
        Ok(())
    }

    #[test]
    fn rolling_mark_retention_cannot_duplicate_an_identical_gate_request() -> Result<()> {
        use crate::market::policy::{MarkClock, Playback};
        let mut run: Research = serde_json::from_value(json!({
            "signal_version":"immutable-graph","exchange":"gate",
            "profile":{"projection":{"context":{"venue":"gate"}}},"revision":7,
            "symbol":"ETH_USDT","start":"","end":"","from":1766854800,"until":1798390800,
            "sample_seconds":60,"source":"derived-copy","research_settings":{},"rolling_snapshot":false
        }))?;
        run.signal_source = Some(SignalSource::Gate);
        let mut play = Playback::bars(None, 60, 60, run.until - run.from);
        play.marks = Some(MarkClock {
            older: [None, Some(1781319600), Some(1789869600), Some(1795568400)],
            five_until: Some(1797850800),
            minute_until: None,
        });
        run.playback = Some(play);
        let request = run.key()?;
        let frozen = fingerprint(&run)?;
        run.playback.as_mut().unwrap().marks.as_mut().unwrap().older[3] = Some(1795572000);
        assert_eq!(run.key()?, request);
        assert_ne!(fingerprint(&run)?, frozen);
        run.sample_seconds = 10;
        assert_ne!(run.key()?, request);
        run.sample_seconds = 60;
        run.from += 60;
        assert_ne!(run.key()?, request);
        Ok(())
    }

    #[test]
    fn new_signal_runs_follow_accounts_without_rewriting_frozen_sources() -> Result<()> {
        let legacy = json!({
            "signal_version":"immutable-graph", "exchange":"gate",
            "profile":{"projection":{"context":{"venue":"gate"}}}, "revision":7,
            "symbol":"ETH_USDT", "start":"", "end":"", "from":0, "until":0,
            "sample_seconds":10,"source":"public","research_settings":{},"rolling_snapshot":false
        });
        let mut run: Research = serde_json::from_value(legacy.clone())?;
        assert_eq!(serde_json::to_value(&run)?, legacy);
        assert_eq!(run.signal_mode(), SignalSource::Strategy);
        let original = run.key()?;
        run.playback = Some(crate::market::policy::Playback::bars(None, 10, 10, 300));
        assert_eq!(run.key()?, original);
        run.playback = Some(crate::market::policy::Playback::bars(None, 1, 10, 300));
        assert_ne!(run.key()?, original);
        run.playback = None;
        run.signal_source = Some(SignalSource::Gate);
        assert_ne!(run.key()?, original);
        run.runtime = Some(Default::default());
        let public = run.key()?;
        run.signal_source = None;
        assert_ne!(run.key()?, public);
        run.runtime = None;
        let fixed = fingerprint(&run)?;
        run.signal_source = Some(SignalSource::default());
        assert_ne!(fingerprint(&run)?, fixed);
        run.exchange = "okx".into();
        assert_eq!(run.signal_exchange(), "okx");
        run.signal_source = Some(SignalSource::Strategy);
        assert_eq!(run.signal_exchange(), "gate");
        assert_eq!(run.exchange, "okx");
        assert!(run.uses_public_history());
        run.source = "derived-immutable".into();
        assert!(run.uses_public_history());
        run.signal_source = None;
        assert!(!run.uses_public_history());
        run.source = "local".into();
        assert!(!run.uses_public_history());
        Ok(())
    }
}
