//! Declarative JSON pointers only. There is no scripting, evaluation of
//! response content, unit guessing or implicit dollar-to-coin conversion.
use super::{Kind, Provider, public::Window};
use crate::{domain::Bar, market::OpenInterest, workbench::quotes::number};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Unit {
    Seconds,
    #[default]
    Millis,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Columns {
    rows: String,
    time: String,
    unit: Unit,
    open_time: bool,
    pub(super) symbol: String,
    exchange: String,
    open: String,
    high: String,
    low: String,
    close: String,
    volume: String,
    value: String,
}

fn pointer(s: &str) -> bool {
    s.is_empty()
        || (s.len() <= 96
            && s.starts_with('/')
            && s.split('/').count() <= 9
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-._".contains(&c)))
}

impl Columns {
    pub(super) fn liquidvision(&self) -> bool {
        self.rows.is_empty()
            && self.time == "/ts"
            && self.unit == Unit::Millis
            && self.exchange == "/exchange"
            && self.symbol == "/symbol"
            && self.value == "/oi"
    }
    pub(super) fn validate(&self, kind: Kind) -> Result<()> {
        let bar = [&self.open, &self.high, &self.low, &self.close, &self.volume];
        let fields = [
            &self.rows,
            &self.time,
            &self.symbol,
            &self.exchange,
            &self.value,
        ];
        ensure!(
            fields.into_iter().chain(bar).all(|s| pointer(s)),
            "请使用 /data/list、/0 等 JSON 指针"
        );
        ensure!(!self.time.is_empty(), "请指定时间戳字段");
        if kind == Kind::Candles {
            ensure!(
                bar.iter().all(|s| !s.is_empty()) && self.value.is_empty(),
                "K 线须包含开、高、低、收、基础币成交量"
            );
        } else {
            ensure!(
                matches!(kind, Kind::Interest | Kind::Snapshot)
                    && !self.value.is_empty()
                    && bar.iter().all(|s| s.is_empty())
                    && !self.open_time,
                "仅支持映射 K 线或单边基础币持仓量，持仓量时间应为实际观测时间"
            );
            let value = self.value.to_ascii_lowercase();
            ensure!(
                !["usd", "notional", "quote", "turnover", "openinterestvalue"]
                    .iter()
                    .any(|s| value.contains(s)),
                "不可将名义金额作为单边基础币持仓量"
            );
        }
        let mut unique = std::collections::HashSet::new();
        ensure!(
            [&self.time, &self.symbol, &self.exchange, &self.value]
                .into_iter()
                .chain(bar)
                .filter(|s| !s.is_empty())
                .all(|s| unique.insert(s)),
            "同一字段不能映射成不同数据"
        );
        Ok(())
    }
    fn time_ms(&self, row: &Value) -> Result<i64> {
        let v = row.pointer(&self.time).context("未匹配到时间戳字段")?;
        let t = v
            .as_i64()
            .or_else(|| v.as_str()?.parse().ok())
            .context("时间戳须为整数")?;
        let t = match self.unit {
            Unit::Seconds => t.checked_mul(1000).context("秒时间越界")?,
            Unit::Millis => t,
        };
        ensure!((0..=253402300799999).contains(&t), "响应时间越界");
        Ok(t)
    }
    fn seconds(&self, row: &Value) -> Result<i64> {
        let t = self.time_ms(row)?;
        ensure!(t % 1000 == 0, "历史时间必须对齐到整秒");
        Ok(t / 1000)
    }
    fn entries<'a>(&self, p: &Provider, symbol: &str, data: &'a Value) -> Result<Vec<&'a Value>> {
        let contract = p.venue.contract(symbol)?;
        let rows = data.pointer(&self.rows).context("未匹配到数据列表")?;
        let items = match rows {
            Value::Array(list) => list.as_slice(),
            Value::Object(_) if p.kind == Kind::Snapshot => std::slice::from_ref(rows),
            _ => anyhow::bail!("数据列表不是 JSON 数组"),
        };
        ensure!(items.len() <= 10_000, "行情列表过长");
        let mut out = Vec::new();
        for row in items {
            if !self.exchange.is_empty() {
                let Some(name) = row.pointer(&self.exchange).and_then(Value::as_str) else {
                    continue;
                };
                if !name.eq_ignore_ascii_case(p.venue.id()) {
                    continue;
                }
            }
            if !self.symbol.is_empty() {
                let Some(instrument) = row.pointer(&self.symbol).and_then(Value::as_str) else {
                    continue;
                };
                if instrument != symbol && instrument != contract {
                    continue;
                }
            }
            ensure!(
                row.get("stale").is_none_or(|v| v == false)
                    && row.get("closed").is_none_or(|v| v == true),
                "服务标记为过期或未收盘"
            );
            out.push(row);
        }
        ensure!(!out.is_empty(), "找不到所选交易所和合约的数据");
        Ok(out)
    }

    pub(super) fn candles(&self, p: &Provider, w: &Window<'_>, data: &Value) -> Result<Vec<Bar>> {
        let mut out = Vec::new();
        for row in self.entries(p, w.symbol, data)? {
            let time = self.seconds(row)?;
            let ts = if self.open_time {
                time + i64::from(w.step)
            } else {
                time
            };
            ensure!(ts > w.start && ts <= w.end, "K 线时间越界");
            let bar = Bar {
                ts,
                open: field(row, &self.open)?,
                high: field(row, &self.high)?,
                low: field(row, &self.low)?,
                close: field(row, &self.close)?,
                volume: field(row, &self.volume)?,
                ..Default::default()
            };
            bar.validate(w.step)?;
            out.push(bar);
        }
        out.sort_unstable_by_key(|r| r.ts);
        Ok(out)
    }

    pub(super) fn interest(
        &self,
        p: &Provider,
        w: &Window<'_>,
        data: &Value,
    ) -> Result<Vec<OpenInterest>> {
        let mut out = vec![];
        for row in self.entries(p, w.symbol, data)? {
            let ts = self.seconds(row)?;
            ensure!((w.start..=w.end).contains(&ts), "持仓量时间越界");
            out.push(OpenInterest {
                ts,
                value: field(row, &self.value)?,
                visible_at: None,
            });
        }
        out.sort_unstable_by_key(|r| r.ts);
        OpenInterest::validate(&out)?;
        Ok(out)
    }
    pub(super) fn snapshot(
        &self,
        p: &Provider,
        symbol: &str,
        data: &Value,
        received: i64,
    ) -> Result<(i64, f64)> {
        let rows = self.entries(p, symbol, data)?;
        ensure!(rows.len() == 1, "同一合约存在多个瞬时观测");
        let row = rows[0];
        let ms = self.time_ms(row)?;
        let value = field(row, &self.value)?;
        ensure!(
            (received - 120_000..=received).contains(&ms)
                && row
                    .get("age_s")
                    .is_none_or(|v| number(v).is_some_and(|n| (0.0..=120.0).contains(&n))),
            "持仓量快照超过 120 秒或来自未来"
        );
        ensure!(value > 0.0 && value <= 1e20, "持仓量快照数量无效");
        Ok((ms, value))
    }
}
fn field(row: &Value, key: &str) -> Result<f64> {
    row.pointer(key)
        .and_then(number)
        .context("未匹配到有效的数值字段")
}
