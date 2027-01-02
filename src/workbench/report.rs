//! Project the native Parquet results onto the existing research charts.
//! Always read the complete fills table, not the short report preview.
pub(crate) mod entry_review;
pub(crate) mod pages;
use super::replay::Research;
use crate::{
    backtest::{self, Summary},
    config::Job,
    storage::read_json,
};
use anyhow::{Context, Result, ensure};
use parquet::{
    file::reader::{FileReader, SerializedFileReader},
    record::RowAccessor,
};
use serde_json::{Value, json};
use std::{fs::File, path::Path};

#[derive(Default)]
struct Executions {
    rows: Vec<Value>,
    grouping: FillGroups,
    truncated: bool,
    calibrated: Option<super::calibrated::Breakdown>,
}

/// The live chart and final report must use identical netting, labels and fees.
#[derive(Default)]
pub(crate) struct FillGroups {
    group: [u64; 2],
    net: [f64; 2],
    next: u64,
}
pub(crate) const MAX_DISPLAY_FILLS: usize = 50_000;

impl FillGroups {
    pub(crate) fn row(&mut self, symbol: &str, lev: u16, row: &crate::engine::Fill) -> Value {
        use crate::engine::Action;
        let i = row.side.index();
        let action = match row.action {
            Action::Open if self.group[i] > 0 => Action::Add,
            Action::Open => {
                self.next += 1;
                self.group[i] = self.next;
                self.net[i] = 0.;
                Action::Open
            }
            Action::Close if row.remaining > 0 => Action::Reduce,
            action => action,
        };
        self.net[i] += row.realized - row.fee;
        let qty = row.units;
        let price = row.price;
        let mut fill = json!({"ts":row.at,"at_close":false,"trade_id":self.group[i],"side":row.side,
            "action":action,"order_id":row.order_id,"signal_at":row.signal_at,"visible_at":row.visible_at,
            "reason":row.reason,"qty":qty,"unit":symbol.trim_end_matches("_USDT"),
            "price":price,"fee":row.fee,"notional":qty*price,"margin":qty*price/f64::from(lev),
            "leverage":lev,"cash":row.cash});
        if action == Action::Close {
            fill["pnl"] = json!(self.net[i]);
            fill["pnl_basis"] = json!("整笔净盈亏");
            self.group[i] = 0;
        } else if action == Action::Reduce {
            fill["pnl"] = json!(row.realized);
            fill["pnl_basis"] = json!("毛盈亏");
        }
        fill
    }
}

impl Executions {
    fn push(&mut self, job: &Job, row: &crate::engine::Fill) {
        if self.rows.len() >= MAX_DISPLAY_FILLS {
            self.truncated = true;
            return;
        }
        self.rows.push(
            self.grouping
                .row(&job.instrument.symbol, job.strategy.leverage, row),
        );
    }
    fn read(dir: &Path, job: &Job) -> Result<Self> {
        let reader = SerializedFileReader::new(File::open(dir.join("trades.parquet"))?)?;
        let mut trades = Self::default();
        for row in reader.into_iter().take(MAX_DISPLAY_FILLS + 1) {
            let r = row?;
            trades.push(
                job,
                &crate::engine::Fill {
                    order_id: r.get_long(0)?.try_into()?,
                    signal_at: r.get_long(1)?,
                    at: r.get_long(2)?,
                    visible_at: r.get_long(3)?,
                    action: serde_json::from_value(json!(r.get_string(4)?))?,
                    side: serde_json::from_value(json!(r.get_string(5)?))?,
                    reason: serde_json::from_value(json!(r.get_string(6)?))?,
                    lots: r.get_long(7)?,
                    remaining: r.get_long(8)?,
                    units: r.get_double(9)?,
                    price: r.get_double(10)?,
                    fee: r.get_double(11)?,
                    realized: r.get_double(12)?,
                    trade_net: None,
                    cash: r.get_double(13)?,
                },
            );
        }
        if job.strategy.calibrated.is_some() {
            trades.calibrated = Some(super::calibrated::breakdown(
                dir,
                &mut trades.rows,
                trades.truncated,
            )?);
        }
        Ok(trades)
    }
}

/// Keep local extremes in chronological order. Include each new drawdown
/// record so that the displayed trough agrees with the full resolution run.
fn equity(dir: &Path, start: i64) -> Result<(Vec<(i64, f64)>, u64)> {
    let reader = SerializedFileReader::new(File::open(dir.join("equity.parquet"))?)?;
    let count = reader.metadata().file_metadata().num_rows() as u64;
    let stride = if count <= 30_000 {
        1
    } else {
        count.div_ceil(2500)
    };
    let mut curve = vec![];
    let mut bucket = Vec::new();
    let mut deepest = (0., (start, 0.));
    let mut peak = (start, 0.);
    let mut top = peak;
    for row in reader {
        let row = row?;
        let ts = row.get_long(0)?;
        if ts <= start {
            continue;
        }
        let v = row.get_double(5)?;
        let point = (ts, v);
        let dd = row.get_double(6)?;
        if v > peak.1 {
            peak = point;
        }
        if dd > deepest.0 {
            deepest = (dd, point);
            top = peak;
        }
        if stride == 1 {
            curve.push(point);
            continue;
        }
        bucket.push(point);
        if bucket.len() as u64 >= stride {
            append_extremes(&bucket, &mut curve);
            bucket.clear();
        }
    }
    append_extremes(&bucket, &mut curve);
    if stride != 1 && deepest.0 > 0. {
        if top.0 > start {
            curve.push(top)
        }
        curve.push(deepest.1);
        curve.sort_unstable_by_key(|p| p.0);
        curve.dedup_by_key(|p| p.0);
    }
    Ok((curve, stride))
}
fn append_extremes(bucket: &[(i64, f64)], curve: &mut Vec<(i64, f64)>) {
    if bucket.is_empty() {
        return;
    }
    let cmp = |a: &&(i64, f64), b: &&(i64, f64)| a.1.total_cmp(&b.1);
    let low = bucket.iter().min_by(cmp).unwrap();
    let high = bucket.iter().max_by(cmp).unwrap();
    for p in bucket.iter().filter(|p| {
        p.0 == low.0 || p.0 == high.0 || p.0 == bucket[0].0 || p.0 == bucket.last().unwrap().0
    }) {
        curve.push(*p);
    }
}

// A long-running chart grows by one point per sample. Compact on time
// boundaries that are multiples of the previous bucket width. Preserve the
// worst peak/trough pair even if both land inside a single new bucket.
pub(crate) fn compact_curve(
    curve: &mut Vec<(i64, f64)>,
    start: i64,
    width: i64,
    capital: f64,
    stride: &mut u64,
    buckets: u64,
) {
    let Some(last) = curve.last() else { return };
    let samples = ((last.0 - start) / width) as u64;
    let target = samples.div_ceil(buckets);
    while *stride < target {
        *stride *= 2;
    }
    let bucket = |t: i64| (t - start - 1) / (width * *stride as i64);
    let mut out = Vec::new();
    let mut peak = (start, capital);
    let mut worst = (0., peak, peak);
    for group in curve.chunk_by(|a, b| bucket(a.0) == bucket(b.0)) {
        for &p in group {
            if p.1 > peak.1 {
                peak = p;
            }
            let loss = 1. - p.1 / peak.1;
            if loss > worst.0 {
                worst = (loss, peak, p);
            }
        }
        append_extremes(group, &mut out);
    }
    if worst.0 > 0. {
        if worst.1.0 > start {
            out.push(worst.1);
        }
        out.push(worst.2);
        out.sort_unstable_by_key(|p| p.0);
        out.dedup_by_key(|p| p.0);
    }
    *curve = out;
}

fn percentage(value: f64, base: f64) -> Option<f64> {
    if base > 0.0 {
        Some(100.0 * value / base)
    } else {
        None
    }
}

pub(crate) const SUMMARY_NOTE: &str =
    "从升级备份恢复的历史回测仅保留汇总。请重新回测生成成交明细和图表。";

pub fn basic(s: &Summary) -> Value {
    json!({"kind":"strategy_replay_v1","engine":"quantxzemo","symbol":s.symbol,"state":"complete",
        "engine_label":"因子策略 · QuantXZeMo","start_ts":s.start,"end_ts":s.end,"capital":s.capital,"ending":s.equity,"cash":s.cash,
        "return_pct":s.return_pct,"max_drawdown_pct":s.max_drawdown_pct,"trades":s.closed_trades,"wins":s.wins,
        "win_rate_pct":percentage(s.wins as f64, s.closed_trades as f64),
        "net_pnl":s.equity-s.capital,"realized_net_pnl":s.cash-s.capital,"unrealized":s.unrealized,
        "fees":s.fees,"funding":s.funding,"raw_candidates":s.signals,"liquidations":s.maintenance_calls,
        "open_at_end":u8::from(s.long_lots>0)+u8::from(s.short_lots>0),"fingerprint":s.strategy_sha256,
        "samples":s.samples,"orders":s.orders,"fills":s.fills,"data_version":s.data_version,"tape_sha256":s.tape_sha256})
}

pub fn detail(dir: &Path, run: &Research) -> Result<Value> {
    let (view, summary) = Projection::open(dir)?;
    view.render(run, &summary)
}

// The optional in-memory browser view is rebuildable from the verified seed
// and journal. A worker with no viewers never builds or polls a chart.
pub(super) struct Projection {
    interest: super::interest::Coverage,
    job: Job,
    trades: Executions,
    curve: Vec<(i64, f64)>,
    stride: u64,
    signals: std::collections::VecDeque<crate::engine::Signal>,
    pub cursor: i64,
    pub chain: String,
}
impl Projection {
    pub(super) fn open(dir: &Path) -> Result<(Self, Summary)> {
        backtest::verify(dir)?;
        let mut job: Job = read_json(&dir.join("job.json"))?;
        let s: Summary = read_json(&dir.join("summary.json"))?;
        let trades = Executions::read(dir, &job)?;
        let (curve, stride) = equity(dir, s.start)?;
        let preview: backtest::Preview = read_json(&dir.join("preview.json"))?;
        job.data.cross = Vec::new();
        let mut interest = super::interest::Coverage::default();
        interest.observe(&job.data.open_interest);
        job.data.open_interest = Vec::new();
        Ok((
            Self {
                interest,
                job,
                trades,
                curve,
                stride,
                signals: preview.signals,
                cursor: s.end,
                chain: s.tape_sha256.clone(),
            },
            s,
        ))
    }

    pub(super) fn append(&mut self, part: crate::backtest::follow::Part) -> Result<()> {
        self.interest.observe(&part.open_interest);
        let w = i64::from(self.job.data.interval_secs);
        for step in part.steps {
            ensure!(step.point.ts == self.cursor + w, "增量报告的时间不连续");
            self.cursor = step.point.ts;
            self.curve.push((self.cursor, step.point.equity));
            if self.curve.len() > 30_000 {
                compact_curve(
                    &mut self.curve,
                    self.job.data.trade_from.context("自动回测缺少起点")?,
                    w,
                    self.job.simulation.capital,
                    &mut self.stride,
                    2500,
                );
            }
            for fill in step.fills {
                self.trades.push(&self.job, &fill);
            }
            if let Some(signal) = step.signal {
                self.signals.push_back(signal);
                if self.signals.len() > 200 {
                    self.signals.pop_front();
                }
            }
        }
        self.job.data.replacements.extend(part.changes);
        super::history::cache::coalesce(&mut self.job.data.replacements);
        Ok(())
    }
    pub(super) fn render(&self, run: &Research, s: &Summary) -> Result<Value> {
        let job = &self.job;
        let interest = self.interest.through(run.until);
        let stride = self.stride;
        let truncated = self.trades.truncated;
        let (mut rows, curve) = (self.trades.rows.clone(), &self.curve);
        ensure!(
            s.symbol == run.symbol
                && s.start == run.from
                && s.end == run.until
                && self.cursor == s.end,
            "报告与请求的行情范围不匹配"
        );
        ensure!(
            curve
                .last()
                .is_some_and(|v| v.0 == s.end && (v.1 - s.equity).abs() < 1e-6),
            "报告权益与期末余额不一致"
        );
        let source = match run.source.as_str() {
            "sample" => "离线示例行情",
            "public" => "公开行情",
            _ if run.binance_daily() => "币安 USD-M 官方日归档",
            _ => "导入归档",
        };
        let mut notes = if let Some(bound) = &job.strategy.calibrated {
            let source = if super::calibration::selected(&run.profile) {
                "策略组件按时点生成信号"
            } else {
                "私有校准归档"
            };
            let mut lines = vec![format!(
                "{} · {source} · 每 {} 秒采样，按逐笔成交、标记价格和历史资金费结算。",
                run.exchange, run.sample_seconds
            )];
            if run.exchange == "gate" && run.uses_public_history() {
                lines.push("Gate 历史资金费按实际记录时间入账。整点后 5 秒内的结算可使用该整点已收盘的标记价估算。".into());
            }
            if let Some(stats) = &self.trades.calibrated {
                lines.push(format!("逐笔成交 {} 笔，净收益目标成交 {} 笔，保证金保护 {} 笔。整笔净盈亏已扣除手续费及资金费。", stats.prints, stats.limits, stats.maintenance));
                if bound.policy.costs.allow_open_fallback {
                    lines.push(format!("逐笔覆盖不足时使用下一可成交首笔价格补位，共 {} 笔。分笔时间和价格见执行流水。",stats.fallback));
                }
            }
            lines
        } else {
            vec![format!(
                "{} · {} · 每 {} 秒采样，按可见时点决策，在下一可成交开盘模拟撮合。",
                run.exchange, source, run.sample_seconds
            )]
        };
        if run.custom_bars()
            && let Ok(group) = run.selected()
        {
            use crate::market::sources::Resolved;
            let price = if group.priority.price.is_empty() {
                format!(
                    "信号价格取 {} 同期 OHLC 的等权均值",
                    Resolved::label(&group.price)
                )
            } else {
                format!(
                    "信号价格按 {} 顺序选用首个可用来源",
                    Resolved::channel_label(&group.price, &group.priority.price)
                )
            };
            let volume = if group.priority.volume.is_empty() {
                format!("成交量按基础币合计 {}", Resolved::label(&group.volume))
            } else {
                format!(
                    "成交量按 {} 顺序选用首个可用来源",
                    Resolved::channel_label(&group.volume, &group.priority.volume)
                )
            };
            notes.push(format!(
                "{price}，{volume}。成交与风控使用 {} 合约。",
                run.exchange
            ));
        }
        if let Some(playback) = &run.playback {
            notes[0] = format!("{} · {}", run.exchange, playback.description());
        }
        if let Some(basis) = &job.basis {
            notes.push(format!(
                "凯利样本来自回测 {}。仅计入当前信号之前已经结算的交易。",
                basis.source
            ));
        }
        if !job.data.warmup_5m.is_empty() {
            notes.push(format!(
                "预热使用 {} 根已收盘 5 分钟线，预热数据只计算指标，不参与交易。",
                job.data.warmup_5m.len()
            ));
        }
        if run.source == "sample" {
            notes.push("示例价格仅用于检查操作与规则。".to_owned());
        }
        if !job.data.replacements.is_empty() {
            let mut counts = std::collections::BTreeMap::new();
            for row in &job.data.replacements {
                let total = counts
                    .entry((row.exchange.as_str(), row.symbol.as_str(), row.step))
                    .or_insert(0_u64);
                *total = total.saturating_add(row.rows);
            }
            let detail = counts
                .into_iter()
                .map(|((v, s, t), n)| format!("{v} {s} {t} 秒 {n} 根"))
                .collect::<Vec<_>>()
                .join("、");
            notes.push(format!("跨平台补齐了公开行情缺口（{detail}）。价格和成交量可能与原平台不同。实盘成交和风控使用账户所在平台的行情。"));
        }
        if run.binance_daily() {
            notes.push(format!("币安 USD-M 官方日归档，校验 SHA-256。历史模拟价格步长 {}、数量步长 {}。以本合约收盘价代替标记价，不计历史资金费。",job.instrument.tick_size,job.instrument.lot_size));
            if self.interest.points > 0 {
                notes.push(format!("持仓量来自同合约 metrics 日归档，共 {} 个 5 分钟观测值，按归档时间戳计算，未模拟发布延迟。",self.interest.points));
            }
        }
        if matches!(run.source.as_str(), "sample" | "public") {
            if let Some(sources) = &run.market_sources {
                if let Some(observed) = sources.used_interest(&job.data.version) {
                    notes.push(format!("本次持仓量实际使用过的外部来源为 {observed}。"));
                }
                notes.push(format!(
                    "已配置同交易所行情接口 {}。配置标识 {}。",
                    sources.label(),
                    sources.key().chars().take(12).collect::<String>()
                ));
            }
            if self.interest.points > 0 {
                let rule = if run
                    .selected()
                    .is_ok_and(|s| !s.priority.open_interest.is_empty())
                {
                    "按优先顺序逐点选用首个可用来源"
                } else {
                    "按单边基础币数量汇总"
                };
                notes.push(format!(
                    "持仓量来自 {}，共 {} 个 5 分钟观测。{rule}，未模拟历史发布延迟。",
                    run.market_label(),
                    self.interest.points
                ));
                if let Some(first) = self.interest.first_gap {
                    notes.push(format!("含预热共缺少 {} 个持仓量观测，首个缺口在 {}。不插值、不使用部分合计，依赖缺失值的连续窗口需重新积累。", self.interest.missing, super::replay::readable(first)));
                }
                if let Some(ts) = interest.pending_at {
                    notes.push(format!(
                        "采集时尚未取得 {} 的完整持仓量。末点留空，未计入历史缺口。",
                        super::replay::readable(ts)
                    ));
                }
            }
            notes.push("K 线使用收盘价代替标记价，未计历史资金费。".into());
        }
        if stride > 1 {
            notes.push(format!(
                "权益图分组保留首尾与峰谷，每组最多 {stride} 根，汇总指标按完整采样计算。"
            ))
        }
        if truncated {
            notes.push("页面仅载入前 50,000 条成交，完整明细可下载 Parquet。".into())
        }
        if s.funding != 0. && job.strategy.calibrated.is_none() {
            notes.push("整笔净盈亏另需计入资金费，汇总权益已计入。".into());
            for row in &mut rows {
                if row["pnl_basis"] == "整笔净盈亏" {
                    row["pnl_basis"] = json!("扣手续费后");
                }
            }
        }
        let mut out = basic(s);
        if self.interest.points > 0 {
            out["open_interest_coverage"] = json!(interest);
        }
        // A historical amount belongs to that result, not to an exchange
        // account. Resolve the original budget from this report's profile.
        if run.research_settings.initial_usdt.is_some()
            && let Ok((_, sim)) =
                super::profile::compile(&run.profile, &run.symbol, &Default::default())
        {
            out["strategy_capital"] = json!(sim.capital);
        }
        if let Some(risk) = &s.protection {
            out["risk_events"] = json!(risk.events);
            out["risk_events_count"] = json!(risk.count);
            out["performance_risk"] = json!(job.strategy.risk.performance);
            out["halt_at"] = json!(risk.halt_at);
            out["halt_reason"] = if risk.halt_at.is_some() {
                json!("negative_rolling_net_pnl")
            } else if risk.paused_today {
                json!("loss_streak")
            } else {
                Value::Null
            };
        }
        out["signals"] = json!(self.signals);
        out["indicators"] = json!(job.strategy.indicators);
        out["rules"] = json!(job.strategy.groups);
        out["long_lots"] = json!(s.long_lots);
        out["short_lots"] = json!(s.short_lots);
        if job.strategy.calibrated.is_some() {
            out["engine_label"] = if super::calibration::selected(&run.profile) {
                json!("策略组件 · 精细撮合")
            } else {
                json!("校准分仓 · QuantXZeMo")
            };
            out["calibrated"] = json!(self.trades.calibrated);
            let config = run
                .profile
                .get("projection")
                .filter(|p| p.is_object())
                .unwrap_or(&run.profile["execution_modules"]);
            out["strategy_capital"] = config["costs"]["simulation"]["capital"].clone();
        } else if job.strategy.scores.is_some() {
            out["engine_label"] = json!("评分策略 · QuantXZeMo");
        }
        out["order_fills"] = Value::Array(rows);
        out["daily_equity"] = json!(curve);
        out["exchange"] = json!(run.exchange);
        out["instrument"] = json!(job.instrument);
        out["sample_seconds"] = json!(run.sample_seconds);
        out["runtime"] = json!(run.runtime);
        out["playback"] = json!(run.playback);
        out["position_mode"] =
            json!(crate::exchange::private::PositionMode::required(job.strategy.hedge).name());
        out["exchange_block"] = json!(super::connected::strategy_block(&job.strategy));
        out["leverage"] = json!(job.strategy.leverage);
        out["notes"] = json!(notes);
        out["archive"] = json!(job.data.archive);
        out["replacements"] = json!(job.data.replacements);
        out["backfill_exchanges"] = run.profile["backfill_exchanges"].clone();
        out["max_notional_usdt"] = json!(job.strategy.risk.max_notional_usdt);
        out["sizing"] = json!(job.strategy.sizing);
        if let Some(bound) = &job.strategy.calibrated
            && let Some(module) = bound.policy.allocation.principal
        {
            out["sizing"] =
                json!({"method":"layered","principal":module,"resolved":bound.policy.sizing()?});
        }
        out["simulation"] = json!(job.simulation);
        out["summary_csv"] = json!(format!(
            "期初资金,期末权益,收益率百分比,最大回撤百分比,平仓笔数,盈利笔数,手续费,资金费\r\n{},{},{},{},{},{},{},{}",
            s.capital,
            s.equity,
            s.return_pct,
            s.max_drawdown_pct,
            s.closed_trades,
            s.wins,
            s.fees,
            s.funding
        ));
        Ok(out)
    }
}

/// A library revision also changes when another strategy is edited. Identify
/// the frozen strategy independently of the account, dates, or market replay.
pub fn strategy_fingerprint(profile: &Value) -> Option<String> {
    profile
        .is_object()
        .then(|| crate::domain::fingerprint(profile).ok())
        .flatten()
}

pub fn decode(metadata: &str) -> Result<Research> {
    serde_json::from_str(metadata).context("回测快照无法读取")
}

/// 'before' is the number of rows before the first displayed record. Seek
/// directly to their Parquet row groups, even on a multi-year tape.
pub fn earlier(dir: &Path, before: u64) -> Result<Value> {
    pages::page(dir, true, Some(before), 100)
}

#[derive(serde::Deserialize)]
struct Marker {
    side: crate::domain::Side,
    allowed: bool,
    evidence: MarkerDetails,
}

#[derive(serde::Deserialize)]
struct MarkerDetails {
    price: f64,
    reason: String,
    order: Option<serde::de::IgnoredAny>,
}

/// Windows are open at "start" and closed at "end", like the chart candles.
/// Use the timestamp column statistics to skip unrelated row groups, and only
/// decode the few fields a chart needs from each recorded evaluation.
pub fn markers(dir: &Path, run: &Research, start: i64, end: i64) -> Result<Value> {
    use parquet::file::statistics::Statistics;
    ensure!(
        start >= 0 && end > start && end - start <= 31 * 86400,
        "请选择 31 天内的图表区间"
    );
    let mut rows = vec![];
    if end > run.from && start < run.until {
        let reader = SerializedFileReader::new(File::open(dir.join("evidence.parquet"))?)?;
        for (index, group) in reader.metadata().row_groups().iter().enumerate() {
            if let Some(Statistics::Int64(ts)) = group.column(0).statistics() {
                if ts.max_opt().is_some_and(|&t| t <= start) {
                    continue;
                }
                if ts.min_opt().is_some_and(|&t| t > end) {
                    break;
                }
            }
            for row in reader.get_row_group(index)?.get_row_iter(None)? {
                let row = row?;
                let ts = row.get_long(0)?;
                if ts <= start || ts > end {
                    continue;
                }
                ensure!(rows.len() < 50_000, "图表候选过多，请缩小区间");
                let m: Marker = serde_json::from_str(row.get_string(1)?)?;
                rows.push(json!({"ts":ts,"side":m.side.sign(),"allowed":m.allowed,
                    "ordered":m.evidence.order.is_some(),"reason":m.evidence.reason,
                    "price":m.evidence.price,"sample_seconds":run.sample_seconds}));
            }
        }
    }
    let p = &run.profile;
    Ok(
        json!({"status":"ready","recorded":true,"symbol":run.symbol,"profile_id":p["id"],
        "profile_fingerprint":crate::domain::fingerprint(p)?,
        "start":start,"end":end,"sample_seconds":run.sample_seconds,
        "timing":p["rules"].get("timing").unwrap_or(&p["score_timing"]),
        "bucket_seconds":p["rules"]["minutes"].as_u64().or(p["decision_rules"]["minutes"].as_u64()).unwrap_or(5).min(1440)*60,
        "note":format!("{} 秒采样 · 已保存的回测依据",run.sample_seconds),"rows":rows}),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_follow_keeps_the_interior_drawdown_and_latest_endpoint() {
        let mut stride = 1;
        let mut curve = Vec::new();
        for t in 1..=600_000 {
            let value = match t {
                3 => 110.,
                4 => 52.,
                5 => 130.,
                _ => 100.,
            };
            curve.push((t * 10, value));
            if curve.len() > 30_000 {
                super::compact_curve(&mut curve, 0, 10, 100., &mut stride, 2500);
                assert!(curve.contains(&(30, 110.)));
                assert!(curve.contains(&(40, 52.)));
                assert_eq!(curve.last().unwrap().0, t * 10);
                assert!(curve.windows(2).all(|v| v[0].0 < v[1].0));
                assert!(curve.len() <= 10002);
            }
        }
        assert!(stride <= 256);
    }
}
