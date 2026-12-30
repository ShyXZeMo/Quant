//! Administrator-configured, unsigned public market data. Keep endpoint
//! selection outside indicators and order routing. Each scoped read sees an
//! immutable plan, even if settings are saved while a page is being read.
mod columns;
mod observe;
mod public;
mod route;
mod test_read;
#[cfg(test)]
mod tests;

use crate::{
    domain::fingerprint,
    exchange::venue::{Venue, symbol_ok},
    storage::Store,
};
use anyhow::{Result, ensure};
use columns::Columns;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use std::{collections::HashSet, sync::Arc};

pub(crate) use observe::serve;
pub(super) use route::{candles, contract, interest};
pub(crate) use test_read::{GroupTest, Test};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Candles,
    Interest,
    Contracts,
    Snapshot,
    Stream,
}

impl Kind {
    fn channel(self) -> Self {
        match self {
            Self::Snapshot => Self::Interest,
            Self::Stream => Self::Candles,
            _ => self,
        }
    }
    fn collected(self) -> bool {
        matches!(self, Self::Snapshot | Self::Stream)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Preferred,
    Fallback,
    Disabled,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Provider {
    name: String,
    venue: Venue,
    kind: Kind,
    mode: Mode,
    url: String,
    #[serde(default)]
    symbols: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    columns: Option<Columns>,
}

impl Provider {
    fn matches(&self, symbol: &str) -> bool {
        self.symbols.is_empty() || self.symbols.iter().any(|s| s == symbol)
    }
    // Renaming, selecting different symbols or reordering a source must
    // not discard already observed data for its unchanged symbols.
    fn id(&self) -> Result<String> {
        fingerprint(&(
            "public-provider-v1",
            self.venue,
            self.kind,
            &self.url,
            &self.columns,
        ))
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=40).contains(&self.name.chars().count())
                && self.name.trim() == self.name
                && self
                    .name
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_·.（）()".contains(c)),
            "接口名称请使用 1 至 40 个文字、数字或常用分隔符"
        );
        ensure!(
            self.symbols.len() <= 16
                && self.symbols.iter().all(|s| symbol_ok(s))
                && self.symbols.iter().collect::<HashSet<_>>().len() == self.symbols.len(),
            "请使用 ETH_USDT 格式，最多 16 个合约且不重复"
        );
        if self.kind.collected() {
            ensure!(
                (1..=4).contains(&self.symbols.len()),
                "持续采集请指定 1 至 4 个合约"
            );
        }
        if self.kind == Kind::Snapshot {
            ensure!(self.mode != Mode::Preferred, "瞬时观测仅可显式设为采样备用");
        }
        public::validate(self)?;
        if let Some(c) = &self.columns {
            c.validate(self.kind)?;
        } else {
            ensure!(
                matches!(self.kind, Kind::Candles | Kind::Stream | Kind::Contracts)
                    || self.kind == Kind::Interest && self.venue == Venue::Binance,
                "请为此接口提供 JSON 字段映射"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    providers: Vec<Provider>,
    #[serde(default)]
    connected: bool,
}

impl Config {
    fn validate(&self) -> Result<()> {
        ensure!(self.providers.len() <= 24, "最多配置 24 个行情接口");
        let (mut names, mut seen) = (HashSet::new(), HashSet::new());
        let mut counts = std::collections::HashMap::new();
        let mut observers = 0;
        for p in &self.providers {
            p.validate()?;
            ensure!(names.insert(p.name.to_lowercase()), "接口名称不能重复");
            if p.mode == Mode::Disabled {
                continue;
            }
            ensure!(seen.insert(p.id()?), "同一地址与字段映射请合并到一个接口");
            let count = counts.entry((p.venue, p.kind.channel())).or_insert(0);
            *count += 1;
            ensure!(*count <= 4, "每家交易所每类数据最多启用 4 个自定义来源");
            if p.kind.collected() {
                observers += p.symbols.len();
            }
        }
        ensure!(observers <= 12, "持续采集的合约合计最多 12 个");
        Ok(())
    }
    pub(crate) async fn load(db: &Store) -> Result<(i64, Self)> {
        Self::read(&mut *db.app.acquire().await?).await
    }
    pub(super) async fn read(c: &mut sqlx::SqliteConnection) -> Result<(i64, Self)> {
        let row: Option<(i64, Json<Self>)> =
            sqlx::query_as("SELECT revision,config FROM desk_market_sources WHERE singleton=1")
                .fetch_optional(c)
                .await?;
        let (rev, Json(cfg)) = row.unwrap_or_default();
        cfg.validate()?;
        Ok((rev, cfg))
    }
    pub(crate) async fn save(&self, db: &Store, revision: i64) -> Result<bool> {
        self.validate()?;
        let _guard = db.write_guard()?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        let current: i64 =
            sqlx::query_scalar("SELECT coalesce(max(revision),0) FROM desk_market_sources")
                .fetch_one(&mut *tx)
                .await?;
        if current != revision {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO desk_market_sources(singleton,revision,config,updated)
            VALUES(1,?,?,unixepoch()) ON CONFLICT(singleton) DO UPDATE SET
            revision=excluded.revision,config=excluded.config,updated=excluded.updated",
        )
        .bind(current + 1)
        .bind(Json(self))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }
    pub(crate) async fn status(db: &Store) -> Result<Value> {
        let (revision, config) = Self::load(db).await?;
        let mut health = vec![];
        for provider in &config.providers {
            health.push(observe::status(db, provider).await?);
        }
        Ok(json!({"revision":revision,"config":config,"health":health}))
    }
}

// Only the fingerprint and review labels enter reports. Neither strategy
// drafts nor MCP payloads may supply a URL or override the administrator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    key: String,
    names: Vec<String>,
    sampled: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Plan(Option<Arc<Selected>>);
struct Selected {
    db: Store,
    providers: Vec<Provider>,
    binding: Binding,
    connected: bool,
    used: std::sync::Mutex<std::collections::BTreeSet<usize>>,
}

tokio::task_local! {
    static ACTIVE: Option<Arc<Selected>>;
}
fn current() -> Option<Arc<Selected>> {
    ACTIVE.try_with(Clone::clone).ok().flatten()
}

impl Plan {
    pub(in crate::workbench) fn capture() -> Self {
        Self(current())
    }
    fn select(
        db: &Store,
        config: Config,
        connected: bool,
        include: impl Fn(&Provider) -> bool,
    ) -> Result<Self> {
        let mut providers: Vec<_> = config
            .providers
            .into_iter()
            .filter(|p| {
                p.mode != Mode::Disabled
                    && (!connected || config.connected && p.kind != Kind::Contracts)
                    && include(p)
            })
            .collect();
        if providers.is_empty() {
            return Ok(Self(None));
        }
        // Prefer historical observations to approximate snapshot fallbacks.
        providers.sort_by_key(|p| (p.kind == Kind::Snapshot, p.mode == Mode::Fallback));
        let binding = Binding {
            key: fingerprint(&("market-sources-v1", &providers))?,
            names: providers.iter().map(|p| p.name.clone()).collect(),
            sampled: providers.iter().any(|p| p.kind == Kind::Snapshot),
        };
        Ok(Self(Some(Arc::new(Selected {
            db: db.clone(),
            providers,
            binding,
            connected,
            used: Default::default(),
        }))))
    }
    pub(crate) fn binding(&self) -> Option<Binding> {
        self.0.as_ref().map(|s| s.binding.clone())
    }
    fn used(&self, channel: Kind) -> Vec<&Provider> {
        let Some(plan) = &self.0 else { return vec![] };
        let Ok(used) = plan.used.lock() else {
            return vec![];
        };
        used.iter()
            .filter_map(|&index| plan.providers.get(index))
            .filter(|p| p.kind.channel() == channel)
            .collect()
    }
    pub(super) fn used_interest(&self) -> Option<String> {
        let names = self
            .used(Kind::Interest)
            .into_iter()
            .map(|p| {
                if p.kind == Kind::Snapshot {
                    format!("{}（收盘前采样）", p.name)
                } else {
                    p.name.clone()
                }
            })
            .collect::<Vec<_>>();
        (!names.is_empty()).then(|| names.join("、"))
    }
    // Dataset version names are capped at 80 characters. Encode only the
    // positions in the immutable binding, never the URL or a configurable name.
    pub(super) fn interest_tag(&self) -> Option<String> {
        let plan = self.0.as_ref()?;
        let used = plan.used.lock().ok()?;
        let mut mask = 0u32;
        let mut sample = false;
        for &i in used.iter() {
            let kind = plan.providers[i].kind;
            if kind.channel() == Kind::Interest {
                mask |= 1 << i;
                sample |= kind == Kind::Snapshot;
            }
        }
        let kind = if sample { "采样" } else { "历史" };
        (mask != 0).then(|| format!(" / OI-{kind}-{mask:x}"))
    }
    pub(crate) async fn chart(db: &Store) -> Result<Self> {
        Self::select(db, Config::load(db).await?.1, false, |_| true)
    }
    pub(crate) async fn research(
        db: &Store,
        run: &super::replay::Research,
        connected: bool,
    ) -> Result<Self> {
        if !run.public_inputs() {
            return Ok(Self(None));
        }
        Self::for_config(db, run, connected, &Config::load(db).await?.1)
    }
    pub(super) fn for_config(
        db: &Store,
        run: &super::replay::Research,
        connected: bool,
        config: &Config,
    ) -> Result<Self> {
        if !run.public_inputs()
            || (connected && !config.connected)
            || config.providers.iter().all(|p| p.mode == Mode::Disabled)
        {
            return Ok(Self(None));
        }
        let compiled = if super::calibration::selected(&run.profile) {
            super::calibration::compile(&run.profile)?.plan
        } else {
            run.compile()?.0
        };
        let peer = compiled.strategy.cross_market().map(|(symbol, _)| symbol);
        let selected = run.selected()?;
        let candles = selected.candles();
        let history = crate::market::sources::Backfill::from_profile(&run.profile)?;
        let alternates = if connected {
            Vec::new()
        } else {
            // Backfill is a history-only channel. It can use configured candle
            // and contract readers without adding venues to the OI basket.
            history.candidates(
                &run.exchange,
                if run.sample_seconds == 30 {
                    10
                } else {
                    run.sample_seconds
                },
            )
        };
        Self::select(db, config.clone(), connected, |p| match p.kind.channel() {
            Kind::Interest => {
                compiled.library.uses_open_interest()
                    && p.matches(&run.symbol)
                    && selected.open_interest.contains(&p.venue)
            }
            _ => {
                (candles.contains(&p.venue)
                    || p.venue.id() == run.exchange
                    || alternates.contains(&p.venue))
                    && (p.matches(&run.symbol) || peer.is_some_and(|s| p.matches(s)))
            }
        })
    }
    pub(crate) async fn pinned(
        db: &Store,
        run: &super::replay::Research,
        connected: bool,
    ) -> Result<Self> {
        if run.market_sources.is_none() {
            return Ok(Self(None));
        }
        let latest = Self::research(db, run, connected).await?;
        latest.verify(run)?;
        Ok(latest)
    }
    pub(super) fn verify(&self, run: &super::replay::Research) -> Result<()> {
        ensure!(
            self.binding() == run.market_sources,
            "行情接口配置或执行授权已变化，请重建任务并重新复核。已有报告仍可查看"
        );
        Ok(())
    }
    pub(crate) async fn scope<T>(&self, f: impl Future<Output = T>) -> T {
        ACTIVE.scope(self.0.clone(), f).await
    }
}

pub(super) fn cache_key(key: String) -> Result<String> {
    if let Some(plan) = current() {
        fingerprint(&(key, &plan.binding.key))
    } else {
        Ok(key)
    }
}

pub(super) fn configured(venue: Venue, symbol: &str, oi: bool) -> bool {
    current().is_some_and(|plan| {
        plan.providers.iter().any(|p| {
            p.venue == venue
                && p.matches(symbol)
                && p.kind.channel() == if oi { Kind::Interest } else { Kind::Candles }
        })
    })
}

fn parse_interest_tag(version: &str) -> Option<(u32, bool)> {
    let (kind, bits) = version.split_once(" / OI-")?.1.split_once('-')?;
    let mask = u32::from_str_radix(bits, 16).ok()?;
    (matches!(kind, "历史" | "采样") && (1..1 << 24).contains(&mask))
        .then_some((mask, kind == "采样"))
}

// Follow checkpoints may switch between the exact and standby sources.
// Keep the union in one bounded suffix when exporting a frozen report.
pub(super) fn merge_interest_tag(version: &mut String, source: &str) {
    let Some((mask, sample)) = parse_interest_tag(source) else {
        return;
    };
    let (prior, sampled) = parse_interest_tag(version).unwrap_or_default();
    let kind = if sample || sampled {
        "采样"
    } else {
        "历史"
    };
    if prior != 0
        && let Some(i) = version.find(" / OI-")
    {
        version.truncate(i)
    }
    version.push_str(&format!(" / OI-{kind}-{:x}", mask | prior));
}

impl Binding {
    pub(super) fn used_interest(&self, version: &str) -> Option<String> {
        let (mask, approx) = parse_interest_tag(version)?;
        let names = self
            .names
            .iter()
            .take(24)
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>();
        if names.is_empty() {
            return None;
        }
        let sampled = if approx {
            "，含收盘前采样值"
        } else {
            ""
        };
        Some(format!("{}{sampled}", names.join("、")))
    }
    pub(super) fn key(&self) -> &str {
        &self.key
    }
    pub(crate) fn label(&self) -> String {
        let suffix = if self.sampled {
            "（含采样备用）"
        } else {
            ""
        };
        format!("{}{}", self.names.join("、"), suffix)
    }
}
