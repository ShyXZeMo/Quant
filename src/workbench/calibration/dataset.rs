//! Workspace-private observations. Market and model versions are content
//! addressed. The source index has no path, signal list or order ledger.
use super::{Compiled, home};
use crate::{
    domain::{decode, valid_id},
    learning::{
        Cross,
        price::{Ensemble, Prices},
        recovery::Outcome,
        runner::Sources,
    },
};
use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(super) const MARKET: [&str; 5] = [
    "bars.bin",
    "marks.bin",
    "funding.bin",
    "trades.bin",
    "coverage.bin",
];

const OBSERVATIONS: [&str; 12] = [
    "signal_bars.bin",
    "interest_300.bin",
    "source_300.bin",
    "primary_perp.bin",
    "reference_perp.bin",
    "primary_spot.bin",
    "reference_spot.bin",
    "primary_300.bin",
    "primary_60.bin",
    "reference_300.bin",
    "spot_300.bin",
    "outcomes.bin",
];

pub(super) fn hash(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes))
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub version: u8,
    pub venue: String,
    pub symbol: String,
    pub interval: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_interval: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_interval: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replacements: Vec<crate::market::archive::Replacement>,
    pub start: i64,
    pub until: i64,
    pub reference: Option<String>,
    pub models: Vec<i64>,
    pub refresh: Option<super::feed::FeedSpec>,
    pub files: BTreeMap<String, String>,
}
pub(super) struct Bundle {
    pub path: PathBuf,
    pub hash: String,
    pub index: Index,
    pub evaluation: crate::market::policy::Evaluation,
}
fn check(k: &str) -> bool {
    k.len() == 64
        && k.bytes()
            .all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase())
}
impl Bundle {
    pub(super) fn market(path: &Path) -> Result<Self> {
        let raw = home::read(&path.join("market.json"), 256 * 1024)
            .context("找不到匹配的校准行情与本机模型")?;
        let index: Index = decode(&raw)?;
        let step = i64::from(index.interval);
        ensure!(
            index.version == 1
                && valid_id(&index.venue)
                && valid_id(&index.symbol)
                && step > 0
                && step <= 86400
                && index.start > 0
                && index.start % step == 0
                && index.until % step == 0
                && index.until > index.start
                && index.until <= 8_000_000_000,
            "数据版本、交易所、合约、周期或边界不匹配"
        );
        ensure!(
            MARKET
                .iter()
                .chain([&"source_300.bin"])
                .all(|name| index.files.contains_key(*name))
                && index.files.values().all(|v| check(v))
                // Weekly snapshots for a multi-year public history.
                && index.models.len() <= 520
                && index.models.windows(2).all(|w| w[0] < w[1]),
            "行情或模型清单不完整"
        );
        ensure!(
            index.models.iter().all(|t| *t > 0
                && *t <= 8_000_000_000
                && index.files.contains_key(&format!("price/{t}.json")))
                && index
                    .files
                    .keys()
                    .all(|name| MARKET.contains(&name.as_str())
                        || OBSERVATIONS.contains(&name.as_str())
                        || index
                            .models
                            .iter()
                            .any(|t| name == &format!("price/{t}.json"))),
            "数据源只能包含已声明的行情、样本和价格模型"
        );
        Ok(Self {
            path: path.to_owned(),
            evaluation: crate::market::policy::Evaluation::Close,
            hash: hash(&raw),
            index,
        })
    }

    // Presence only for the source picker. The actual reader always checks
    // each file against its content digest before using any observation.
    pub(super) fn complete(&self) -> bool {
        self.index
            .files
            .keys()
            .all(|name| self.path.join(name).is_file())
    }

    pub fn open(path: &Path, c: &Compiled) -> Result<Self> {
        let data = Self::market(path)?;
        data.validate(c)?;
        Ok(data)
    }
    pub(super) fn validate(&self, c: &Compiled) -> Result<()> {
        let index = &self.index;
        let m = &c.profile.execution_modules.context;
        ensure!(
            index.venue == m.venue && index.symbol == m.contract && index.interval == m.interval,
            "数据版本、交易所、合约或周期不匹配"
        );
        let policy = &c.recipe;
        if let Some(symbol) = &policy.screen.reference {
            ensure!(
                index.reference.as_ref() == Some(symbol)
                    && valid_id(symbol)
                    && ["primary_perp.bin", "reference_perp.bin"]
                        .iter()
                        .all(|f| index.files.contains_key(*f))
                    && (policy.screen.basis.is_none()
                        || ["primary_spot.bin", "reference_spot.bin"]
                            .iter()
                            .all(|f| index.files.contains_key(*f))),
                "参照合约与数据源不一致"
            );
        }
        if matches!(
            policy.price,
            Some(crate::learning::PriceModel::Ensemble { .. })
        ) {
            ensure!(
                index.models.first().is_some_and(|x| *x <= index.start)
                    && [
                        "primary_300.bin",
                        "primary_60.bin",
                        "spot_300.bin",
                        "reference_300.bin"
                    ]
                    .iter()
                    .all(|f| index.files.contains_key(*f)),
                "缺少起始时点可用的价格模型"
            );
        }
        Ok(())
    }

    pub(super) fn file(&self, name: &str, limit: u64) -> Result<Vec<u8>> {
        let expected = self
            .index
            .files
            .get(name)
            .with_context(|| format!("本机数据清单缺少 {name}"))?;
        let data = home::read(&self.path.join(name), limit)?;
        ensure!(&hash(&data) == expected, "本机数据校验失败 {name}");
        Ok(data)
    }

    pub(super) fn rows<const N: usize>(&self, name: &str, step: i64) -> Result<Vec<[f64; N]>> {
        let data = self.file(name, 384 * 1024 * 1024)?;
        ensure!(data.len().is_multiple_of(8 * N), "行情行宽无效 {name}");
        let mut rows = Vec::with_capacity(data.len() / (8 * N));
        let mut last = 0.;
        for b in data.as_chunks::<8>().0.as_chunks::<N>().0 {
            let r = b.map(f64::from_le_bytes);
            ensure!(
                r[0].is_finite()
                    && r[0] >= last
                    && (step == 0 || r[0] > last && r[0] % step as f64 == 0.),
                "行情时点重复或错位 {name}"
            );
            if step > 0 {
                let valid_price = |p: &f64| (1e-12..=1e12).contains(p);
                let valid = if N == 3 && name == "interest_300.bin" {
                    r[1].is_finite()
                        && r[1] >= 0.
                        && r[2].is_finite()
                        && r[2].fract() == 0.
                        && r[2] >= r[0]
                        && r[2] <= 253402300799.
                } else if N == 2 {
                    valid_price(&r[1])
                } else if name == "spot_300.bin" && r[1..].iter().all(|x| x.is_nan()) {
                    true
                } else {
                    r[1..5].iter().all(valid_price)
                        && r[3] <= r[1].min(r[4])
                        && r[2] >= r[1].max(r[4])
                        && (N == 5 || (0.0..=1e21).contains(&r[5]))
                };
                ensure!(valid, "行情价格或数量无效 {name}");
            }
            last = r[0];
            rows.push(r);
        }
        Ok(rows)
    }

    /// Enforce the workspace allowlist as well as the manifest identity.
    pub fn workspace(root: &Path, c: &Compiled) -> Result<Self> {
        let index = home::open(root)?;
        ensure!(
            index.datasets.contains(&c.dataset),
            "该工作区未启用此数据源"
        );
        Self::open(&root.join("datasets").join(&c.dataset), c)
    }
    pub fn read(&self, c: &Compiled) -> Result<Market> {
        let mut market = Market {
            five: self.rows("source_300.bin", 300)?,
            ..Default::default()
        };
        if self.index.files.contains_key("signal_bars.bin") {
            let step = self.index.interval;
            market.signal_bars = self
                .rows::<6>("signal_bars.bin", i64::from(step))?
                .into_iter()
                .map(|[ts, open, high, low, close, volume]| crate::domain::Bar {
                    ts: ts as i64,
                    open,
                    high,
                    low,
                    close,
                    volume,
                    ..Default::default()
                })
                .collect();
            crate::workbench::replay::check_range(
                &market.signal_bars,
                step,
                self.index.start,
                self.index.until,
            )?;
        }
        if self.index.files.contains_key("interest_300.bin") {
            market.interest = self
                .rows::<3>("interest_300.bin", 300)?
                .into_iter()
                .map(|[ts, value, visible]| crate::market::OpenInterest {
                    ts: ts as i64,
                    value,
                    visible_at: Some(visible as i64),
                })
                .collect();
            crate::market::OpenInterest::validate(&market.interest)?;
        }
        ensure!(
            market
                .five
                .first()
                .is_some_and(|v| v[0] <= self.index.start as f64 + 300.)
                && market
                    .five
                    .last()
                    .is_some_and(|v| v[0] >= (self.index.until / 300 * 300) as f64),
            "主周期行情未覆盖声明的回测时段"
        );
        if c.recipe.screen.reference.is_some() {
            market.main = self.rows("primary_perp.bin", 300)?;
            market.peer = self.rows("reference_perp.bin", 300)?;
            if c.recipe.screen.basis.is_some() {
                market.spot = self.rows("primary_spot.bin", 3600)?;
                market.other = self.rows("reference_spot.bin", 3600)?;
            }
        }
        if matches!(
            c.recipe.price,
            Some(crate::learning::PriceModel::Ensemble { .. })
        ) {
            market.asset = self.rows("primary_300.bin", 300)?;
            market.minute = self.rows("primary_60.bin", 60)?;
            market.quoted = self.rows("spot_300.bin", 300)?;
            market.relative = self.rows("reference_300.bin", 300)?;
        }
        self.models(c, &mut market, self.index.start)?;
        Ok(market)
    }
    pub fn models(&self, c: &Compiled, market: &mut Market, from: i64) -> Result<()> {
        if matches!(
            c.recipe.price,
            Some(crate::learning::PriceModel::Ensemble { .. })
        ) {
            let pos = self
                .index
                .models
                .partition_point(|t| *t <= from)
                .saturating_sub(1);
            for date in &self.index.models[pos..] {
                let m: Ensemble =
                    decode(&self.file(&format!("price/{date}.json"), 8 * 1024 * 1024)?)?;
                ensure!(m.cut == *date, "模型生效日期不符");
                m.validate()?;
                market.ensembles.push(m);
            }
        }
        if let Some(cfg) = &c.recipe.recovery
            && cfg.fit.window.bounds(from)?.0 < self.index.start
            && self.index.files.contains_key("outcomes.bin")
        {
            for row in self.rows::<45>("outcomes.bin", 0)? {
                ensure!(
                    row[2].fract() == 0.
                        && row[2] >= 0.
                        && row[2] < 1e15
                        && (row[3] == 0. || row[3] == 1.),
                    "历史样本分组或结果无效"
                );
                let r = Outcome {
                    at: row[0],
                    end: row[1],
                    group: row[2] as i64,
                    failed: row[3] != 0.,
                    inputs: row[4..].to_vec(),
                };
                r.validate()?;
                ensure!(
                    r.end <= self.index.start as f64,
                    "预热标签必须在回测开始前结算"
                );
                market.outcomes.push(r);
            }
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Market {
    pub five: Vec<[f64; 6]>,
    #[serde(skip)]
    pub signal_bars: Vec<crate::domain::Bar>,
    #[serde(skip)]
    pub preview: Option<crate::domain::Bar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interest: Vec<crate::market::OpenInterest>,
    pub main: Vec<[f64; 2]>,
    pub peer: Vec<[f64; 2]>,
    pub spot: Vec<[f64; 2]>,
    pub other: Vec<[f64; 2]>,
    pub asset: Vec<[f64; 5]>,
    pub minute: Vec<[f64; 5]>,
    pub quoted: Vec<[f64; 5]>,
    pub relative: Vec<[f64; 5]>,
    #[serde(skip)]
    pub ensembles: Vec<Ensemble>,
    #[serde(skip)]
    pub outcomes: Vec<Outcome>,
}
impl Market {
    pub fn sources(&self) -> Sources<'_> {
        Sources {
            candles: &self.five,
            signal_bars: &self.signal_bars,
            preview: self.preview,
            interest: &self.interest,
            cross: (!self.main.is_empty()).then_some(Cross {
                primary: &self.main,
                reference: &self.peer,
                spot: &self.spot,
                reference_spot: &self.other,
            }),
            prices: (!self.asset.is_empty()).then_some(Prices {
                asset: &self.asset,
                minute: &self.minute,
                reference: &self.relative,
                spot: &self.quoted,
            }),
            ensembles: &self.ensembles,
            outcomes: &self.outcomes,
        }
    }
}
