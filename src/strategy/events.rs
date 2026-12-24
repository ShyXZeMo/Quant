//! Compile the workbench's news rules once against immutable, time-stamped
//! observations. The portable strategy stores the resulting timeline, so a
//! later calendar update cannot silently change an existing run.
use super::{
    EventPolicy,
    expression::{Expr, Math, parse},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const NAMES: [&str; 8] = [
    "ACTUAL",
    "FORECAST",
    "PREVIOUS",
    "SURPRISE",
    "SIGMA",
    "CHANGE_BP",
    "LOWER",
    "UPPER",
];
const BLS_END: i64 = 1796083200;
const FOMC_END: i64 = 1797206400;
const HISTORY_START: i64 = 1669852800;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactorConfig {
    rules: Vec<Rule>,
    halt: f64,
    #[serde(default = "default_delay")]
    delay: u32,
    #[serde(default)]
    weight_mode: WeightMode,
    archive: Option<Archive>,
}
fn default_delay() -> u32 {
    300
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum WeightMode {
    #[default]
    Active,
    Total,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    source: String,
    #[serde(rename = "match")]
    include: String,
    exclude: String,
    score: String,
    risk: f64,
    confidence: f64,
    weight: f64,
    ttl: f64,
    half: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    start: i64,
    end: i64,
    items: Vec<Observation>,
}
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub source: Option<String>,
    pub published: i64,
    pub seen: Option<i64>,
    pub title: String,
    pub url: Option<String>,
    pub actual: Option<f64>,
    pub forecast: Option<f64>,
    previous: Option<f64>,
    surprise: Option<f64>,
    sigma: Option<f64>,
    change_bp: Option<f64>,
    lower: Option<f64>,
    upper: Option<f64>,
}

pub static RELEASES: LazyLock<Vec<Observation>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../config/releases.json"))
        .expect("invalid bundled economic calendar")
});

fn labeled(text: &str, labels: &[&str]) -> Option<f64> {
    let mut found = None;
    let mut rest = text;
    while let Some((n, label)) = labels
        .iter()
        .filter_map(|word| rest.find(word).map(|n| (n, *word)))
        .min_by_key(|r| r.0)
    {
        rest = rest[n + label.len()..].trim_start_matches([' ', ':', '：']);
        let token = rest
            .split(|c: char| !c.is_ascii_digit() && !matches!(c, '+' | '-' | '.' | ','))
            .next()?;
        if let Ok(v) = token.parse::<f64>()
            && v.abs() <= 1e12
        {
            if found.is_some() {
                return None;
            }
            found = Some(v);
        }
    }
    found
}
impl Observation {
    fn values(&self) -> [Option<f64>; 8] {
        let actual = self
            .actual
            .or_else(|| labeled(&self.title, &["公布值", "实际值", "公布", "实际"]));
        let forecast = self
            .forecast
            .or_else(|| labeled(&self.title, &["预期值", "预期", "预测值"]));
        let previous = self.previous.or_else(|| labeled(&self.title, &["前值"]));
        let delta = actual.zip(forecast).map(|(a, b)| a - b);
        [
            actual,
            forecast,
            previous,
            delta,
            self.sigma,
            self.change_bp,
            self.lower,
            self.upper,
        ]
    }
}

fn expression(expr: &Expr, values: &[Option<f64>; 8]) -> Result<Option<f64>> {
    Ok(match expr {
        Expr::Number(x) => Some(*x),
        Expr::Name(name) => {
            values[NAMES
                .iter()
                .position(|n| *n == name)
                .with_context(|| format!("事件方向公式不支持变量 {name}"))?]
        }
        Expr::Call(name, args) => {
            let op = Math::named(name).context("事件方向公式含有未知函数")?;
            ensure!(args.len() == op.arity(), "事件函数参数个数不正确");
            let mut parts = [None; 3];
            for (out, arg) in parts.iter_mut().zip(args) {
                *out = expression(arg, values)?;
            }
            op.apply(&parts[..args.len()])
        }
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactorTape {
    pub from: i64,
    pub until: i64,
    pub halt: f64,
    pub base: f64,
    pub delay: Option<u32>,
    pub rules: usize,
    pub items: Vec<Matched>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matched {
    pub rule: usize,
    pub source: String,
    pub title: String,
    pub url: Option<String>,
    pub published: i64,
    pub seen: i64,
    pub score: Option<f64>,
    pub surprise: Option<f64>,
    pub risk: f64,
    pub confidence: f64,
    pub weight: f64,
    pub ttl: f64,
    pub half: f64,
}
fn valid_values(risk: f64, confidence: f64, weight: f64, ttl: f64, half: f64) -> bool {
    (0.0..=100.).contains(&risk)
        && (0.0..=100.).contains(&confidence)
        && (0.00001..=10000.).contains(&weight)
        && (1.0..=10080.).contains(&ttl)
        && (0.0..=10080.).contains(&half)
}
fn terms(text: &str) -> Vec<String> {
    text.split('|')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_lowercase)
        .collect()
}
impl FactorTape {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.from > 0
                && self.until > self.from
                && self.until <= 4102444800
                && (1.0..=100.).contains(&self.halt)
                && (0.0..=160000.).contains(&self.base)
                && self.delay.is_none_or(|t| t <= 86400)
                && (1..=16).contains(&self.rules)
                && self.items.len() <= 3200,
            "事件时间范围或权重配置无效"
        );
        let mut last = 0;
        for row in &self.items {
            ensure!(
                row.seen >= last
                    && row.published > 0
                    && row.seen >= row.published
                    && row.seen < 4102444800
                    && row.rule < self.rules
                    && row.score.is_none_or(|v| v.abs() <= 100.)
                    && row.surprise.is_none_or(|v| v.abs() <= 2e12)
                    && row
                        .url
                        .as_ref()
                        .is_none_or(|u| u.starts_with("https://") && u.len() <= 400)
                    && (1..=400).contains(&row.title.trim().chars().count())
                    && !row.source.is_empty()
                    && row.source.len() <= 48
                    && valid_values(row.risk, row.confidence, row.weight, row.ttl, row.half),
                "事件时点、数值或顺序无效"
            );
            last = row.seen;
        }
        Ok(())
    }
}

impl FactorConfig {
    pub fn compile(self) -> Result<EventPolicy> {
        ensure!(
            (1..=16).contains(&self.rules.len()) && self.delay <= 86400,
            "需设置 1 至 16 条事件规则，公告延迟不能超过一天"
        );
        let mut tape = FactorTape {
            from: 1,
            until: 4102444800,
            base: 0.,
            halt: self.halt,
            delay: None,
            rules: self.rules.len(),
            items: vec![],
        };
        ensure!(
            self.rules.iter().any(|r| r.source == "Archive") == self.archive.is_some(),
            "文件来源必须同时设置历史事件文件"
        );
        if let Some(archive) = &self.archive {
            ensure!(
                (1..=200).contains(&archive.items.len())
                    && archive.start > 0
                    && archive.end > archive.start
                    && archive.end < 4102444800,
                "请检查历史事件起止时间和记录数"
            );
            tape.from = archive.start;
            tape.until = archive.end;
            for obs in &archive.items {
                let first = obs.seen.context("历史事件缺少首次可见时间 seen")?;
                ensure!(
                    obs.published >= archive.start
                        && first >= obs.published
                        && first < archive.end
                        && obs.url.is_none()
                        && obs.source.is_none()
                        && (1..=400).contains(&obs.title.trim().chars().count())
                        && obs.sigma.is_none_or(|s| s >= 1e-12)
                        && obs.values().iter().flatten().all(|v| v.abs() <= 1e12)
                        && obs.surprise.is_none_or(|v| Some(v) == obs.values()[3]),
                    "历史事件字段或时间无效，seen 须位于覆盖区间内且不早于 published"
                );
            }
        }
        let mut sources = Vec::new();
        let mut max_age = 1.;
        for (index, rule) in self.rules.iter().enumerate() {
            let include = terms(&rule.include);
            let exclude = terms(&rule.exclude);
            ensure!(
                !include.is_empty()
                    && rule.include.chars().count() <= 160
                    && rule.exclude.chars().count() <= 160
                    && valid_values(rule.risk, rule.confidence, rule.weight, rule.ttl, rule.half),
                "第 {} 条事件规则的关键词、权重或时效无效",
                index + 1
            );
            let code = parse(&rule.score).context("事件方向公式")?;
            expression(&code, &[None; 8])?;
            if !sources.contains(&rule.source) {
                sources.push(rule.source.clone());
            }
            if matches!(self.weight_mode, WeightMode::Total) {
                tape.base += rule.weight;
            }
            max_age = f64::max(max_age, rule.ttl * 60.);
            let items = match rule.source.as_str() {
                "Archive" => &self.archive.as_ref().context("请导入事件文件")?.items,
                "BLS-NFP" | "BLS-CPI" | "BLS-PPI" | "FOMC" => {
                    tape.from = tape.from.max(HISTORY_START);
                    tape.until = tape.until.min(if rule.source == "FOMC" {
                        FOMC_END
                    } else {
                        BLS_END
                    });
                    tape.delay = Some(self.delay);
                    &*RELEASES
                }
                source => bail!(
                    "{source} 缺少可验证的历史覆盖，请将带首次可见时间的事件以 Archive 文件导入"
                ),
            };
            for obs in items {
                if obs.source.as_deref().unwrap_or("Archive") != rule.source {
                    continue;
                }
                let title = obs.title.to_lowercase();
                if !include.iter().any(|s| title.contains(s))
                    || exclude.iter().any(|s| title.contains(s))
                {
                    continue;
                }
                let seen = obs.seen.unwrap_or(obs.published + i64::from(self.delay));
                if (seen - obs.published) as f64 >= rule.ttl * 60. {
                    continue;
                }
                let values = obs.values();
                let score = expression(&code, &values)?.map(|v| v.clamp(-100., 100.));
                tape.items.push(Matched {
                    rule: index,
                    source: rule.source.clone(),
                    title: obs.title.clone(),
                    url: obs.url.clone(),
                    published: obs.published,
                    seen,
                    score,
                    surprise: values[3],
                    risk: rule.risk,
                    confidence: rule.confidence,
                    weight: rule.weight,
                    ttl: rule.ttl,
                    half: rule.half,
                });
            }
        }
        tape.items.sort_by_key(|r| r.seen);
        tape.validate()?;
        Ok(EventPolicy {
            sources,
            max_age_secs: max_age.ceil() as u32,
            require_fresh: false,
            freeze_secs: 0,
            factors: Some(tape),
        })
    }
}
