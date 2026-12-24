use super::{Api, interval};
use crate::{
    domain::Bar,
    strategy::{Indicator, Library},
};
use anyhow::{Result, ensure};
use axum::Json;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    indicator_library: Vec<Indicator>,
    interval: String,
    bars: Vec<(i64, f64, f64, f64, f64, f64)>,
    #[serde(default)]
    offset: usize,
}

pub(super) async fn calculate(Json(input): Json<Input>) -> Api<Json<Value>> {
    Ok(Json(
        tokio::task::spawn_blocking(move || compute(input))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

fn compute(input: Input) -> Result<Value> {
    let step = interval(&input.interval)?;
    ensure!(
        input.bars.len() <= 8192 && input.offset <= input.bars.len(),
        "图表范围超出限制"
    );
    let lib = Library::compile(&input.indicator_library)?;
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
        let values = track.sample(&lib, bar, true);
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
    Ok(json!({"timestamps":times,"series":series,"warmup":lib.warmup()}))
}
