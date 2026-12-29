use super::{Api, interval};
use crate::{
    domain::Bar,
    market::OpenInterest,
    storage::Store,
    strategy::{Indicator, Library},
    workbench::interest,
    workspace::Access,
};
use anyhow::{Result, ensure};
use axum::{Extension, Json, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    indicator_library: Vec<Indicator>,
    interval: String,
    exchange: Option<String>,
    #[serde(default)]
    aggregate_exchanges: crate::exchange::venue::MarketGroup,
    symbol: Option<String>,
    #[serde(default)]
    prime: bool,
    #[serde(default)]
    open_interest: Vec<OpenInterest>,
    bars: Vec<(i64, f64, f64, f64, f64, f64)>,
    #[serde(default)]
    offset: usize,
}

pub(super) async fn calculate(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    headers: HeaderMap,
    Json(mut input): Json<Input>,
) -> Api<Json<Value>> {
    if !input.open_interest.is_empty() && !input.aggregate_exchanges.is_empty() {
        return Err(anyhow::anyhow!("已传入持仓量快照，不能同时请求交易所聚合").into());
    }
    let lib = Library::compile(&input.indicator_library)?;
    let public_until =
        if lib.uses_open_interest() && !input.bars.is_empty() && input.open_interest.is_empty() {
            let tape = super::market::source(&db, &a, &headers)?;
            Some(input.load_interest(&tape, &lib).await?)
        } else {
            None
        };
    Ok(Json(
        tokio::task::spawn_blocking(move || compute(input, lib, public_until))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

impl Input {
    async fn load_interest(
        &mut self,
        source: &crate::workbench::tape::Source,
        lib: &Library,
    ) -> Result<i64> {
        let step = interval(&self.interval)?;
        let exchange = source.venue(self.exchange.as_deref())?;
        interest::supported(
            matches!(source, crate::workbench::tape::Source::Public),
            lib,
        )?;
        let symbol = self.symbol.as_deref().unwrap_or_default();
        let start = self.bars.first().unwrap().0;
        let end = self
            .bars
            .last()
            .unwrap()
            .0
            .saturating_add(i64::from(step))
            .min(super::market::now());
        ensure!(
            self.bars.len() <= 8192
                && self.offset <= self.bars.len()
                && start >= 0
                && end > start
                && end - start <= 370 * 86400,
            "持仓量图表范围无效，单次最多 370 天"
        );
        let inst = source.instrument(&exchange, symbol).await?;
        let history = lib.warmup() + lib.quota_history_secs().div_ceil(step as usize);
        let needed = history.saturating_sub(self.offset);
        let from = if self.prime && needed > 0 && matches!(step, 300 | 900 | 1800 | 3600) {
            start.saturating_sub(needed as i64 * i64::from(step))
        } else {
            start
        };
        ensure!(
            from >= 0 && (start - from) / i64::from(step) + self.bars.len() as i64 <= 8192,
            "图表预热超过 8192 根，请缩短周期窗口或在回测中查看"
        );
        self.open_interest = interest::collect(
            source,
            &inst,
            lib,
            &self.aggregate_exchanges,
            from,
            end,
            None,
        )
        .await?;
        if from < start {
            let history = source.bars(&inst, step, step, from, start).await?;
            self.offset += history.len();
            self.bars.splice(
                0..0,
                history.into_iter().map(|b| {
                    (
                        b.ts - i64::from(step),
                        b.open,
                        b.high,
                        b.low,
                        b.close,
                        b.volume,
                    )
                }),
            );
        }
        Ok(end)
    }
}

fn compute(input: Input, lib: Library, public_until: Option<i64>) -> Result<Value> {
    let step = interval(&input.interval)?;
    ensure!(
        input.bars.len() <= 8192 && input.offset <= input.bars.len(),
        "图表范围超出限制"
    );
    OpenInterest::validate(&input.open_interest)?;
    let mut coverage = interest::Coverage::default();
    coverage.observe(&input.open_interest);
    if let Some(end) = public_until {
        coverage = coverage.through(end);
    }
    let slots = input
        .indicator_library
        .iter()
        .map(|i| lib.slot(&i.id))
        .collect::<Result<Vec<_>>>()?;
    let n = input.bars.len() - input.offset;
    let mut times = Vec::with_capacity(n);
    let mut cols = vec![Vec::with_capacity(n); slots.len()];
    let mut track = lib.tracker();
    let mut prev = None;
    for (i, (start, open, high, low, close, volume)) in input.bars.into_iter().enumerate() {
        let bar = Bar {
            ts: start.saturating_add(step.into()),
            open,
            high,
            low,
            close,
            volume,
            mark: None,
            liquidity_lots: None,
            visible_at: None,
            funding_bps: None,
        };
        bar.validate(if step == 604800 { 86400 } else { step })?;
        if let Some(end) = prev {
            ensure!(start >= end, "图表时间重复或逆序");
            if start != end {
                track = lib.tracker();
            }
        }
        prev = Some(bar.ts);
        let values = track.sample_with_interest(&lib, bar, &input.open_interest, true);
        if i >= input.offset {
            times.push(start);
            for (col, &s) in cols.iter_mut().zip(&slots) {
                col.push(values[s]);
            }
        }
    }
    let series: BTreeMap<_, _> = input
        .indicator_library
        .into_iter()
        .map(|row| row.id)
        .zip(cols)
        .collect();
    Ok(
        json!({"timestamps":times,"series":series,"warmup":lib.warmup()+lib.quota_history_secs().div_ceil(step as usize),"open_interest_delays":lib.interest_delays().collect::<Vec<_>>(),"open_interest_coverage":coverage}),
    )
}
