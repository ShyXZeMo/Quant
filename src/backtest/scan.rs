//! Bounded Cartesian grids over a fixed tape. Each point keeps its complete report.
use super::Summary;
use crate::{
    config::Job,
    storage::{Staging, write_json},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub type Parameters = BTreeMap<String, Value>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub dimensions: Vec<Dimension>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dimension {
    pub path: String,
    pub values: Vec<Value>,
}

impl Grid {
    pub fn combinations(&self, limit: usize) -> Result<Vec<Parameters>> {
        ensure!(
            (1..=6).contains(&self.dimensions.len()),
            "扫描需包含 1 至 6 个维度"
        );
        let mut params = vec![Parameters::new()];
        for d in &self.dimensions {
            let path = &d.path;
            ensure!(
                path.len() <= 160
                    && !params[0].contains_key(path)
                    && matches!(
                        path.split('/').collect::<Vec<_>>().as_slice(),
                        [
                            "",
                            "strategy",
                            "leverage"
                                | "confirm_samples"
                                | "warmup"
                                | "clean_warmup"
                                | "period_secs"
                                | "first"
                                | "hedge"
                        ] | [
                            "",
                            "strategy",
                            "sizing" | "risk" | "groups" | "stages" | "events",
                            ..
                        ] | ["", "strategy", "indicators", _, "expression"]
                            | ["", "simulation", _]
                    ),
                "不可扫描或重复的路径 {path}"
            );
            ensure!(
                !d.values.is_empty() && params.len().saturating_mul(d.values.len()) <= limit,
                "组合数应在 1 至 {limit} 之间"
            );
            let mut next = Vec::with_capacity(params.len() * d.values.len());
            for (i, v) in d.values.iter().enumerate() {
                ensure!(
                    (v.is_number()
                        || v.is_boolean()
                        || v.as_str().is_some_and(|s| s.len() <= 1024))
                        && !d.values[..i].contains(v),
                    "参数 {path} 需要互不重复的标量"
                );
            }
            for p in params {
                for v in &d.values {
                    let mut item = p.clone();
                    item.insert(path.clone(), v.clone());
                    next.push(item);
                }
            }
            params = next;
        }
        Ok(params)
    }
}

/// Every point assigns all its dimensions. The immutable data object stays in place.
pub(crate) fn apply(job: &mut Job, parameters: &Parameters) -> Result<()> {
    if parameters.is_empty() {
        return Ok(());
    }
    let mut root = json!({"strategy":job.strategy,"simulation":job.simulation});
    for (path, value) in parameters {
        let item = root
            .pointer_mut(path)
            .with_context(|| format!("参数路径不存在 {path}"))?;
        ensure!(
            !item.is_array() && !item.is_object(),
            "扫描只可修改已有标量 {path}"
        );
        *item = value.clone();
    }
    job.strategy =
        serde_json::from_value(root["strategy"].take()).context("扫描参数不符合策略结构")?;
    job.simulation =
        serde_json::from_value(root["simulation"].take()).context("扫描参数不符合模拟结构")?;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct Trial {
    pub directory: String,
    pub parameters: Parameters,
    pub summary: Summary,
}

pub fn run(mut job: Job, grid: &Grid, archives: &Path, output: &Path) -> Result<Vec<Trial>> {
    let points = grid.combinations(128)?;
    job.compile()?;
    let stage = Staging::new(output)?;
    write_json(&stage.path().join("grid.json"), grid)?;
    let mut trials = Vec::with_capacity(points.len());
    // One active simulation and one set of Parquet buffers, even for 128 points.
    for (i, parameters) in points.into_iter().enumerate() {
        apply(&mut job, &parameters)?;
        let directory = format!("trial-{:03}", i + 1);
        let summary = super::run(
            &job,
            archives,
            &stage.path().join(&directory),
            None,
            |_, _| Ok(()),
        )
        .with_context(|| format!("参数组合 {directory} 校验或运行失败"))?;
        trials.push(Trial {
            directory,
            parameters,
            summary,
        });
    }
    trials.sort_by(|a, b| {
        b.summary
            .return_pct
            .total_cmp(&a.summary.return_pct)
            .then(
                a.summary
                    .max_drawdown_pct
                    .total_cmp(&b.summary.max_drawdown_pct),
            )
            .then(a.directory.cmp(&b.directory))
    });
    write_json(&stage.path().join("ranking.json"), &trials)?;
    stage.publish(output)?;
    Ok(trials)
}
