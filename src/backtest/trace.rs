//! Human-readable, one-pass causal trace. Read the same evaluated slots used
//! by the exchange simulator, including state and unknown observations.
use super::{Engine, Job, Path, replay_step, source};
use crate::domain::Side;
use anyhow::{Context, Result, ensure};
use std::fs;

pub fn trace(job: &Job, archives: &Path, output: &Path, all_samples: bool) -> Result<u64> {
    ensure!(
        job.data.ordered.is_none() && job.strategy.calibrated.is_none(),
        "因子跟踪支持标准 K 线任务"
    );
    ensure!(!output.exists(), "输出已存在 {}", output.display());
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(fs::metadata(dir)?.is_dir(), "跟踪输出目录无效");
    let temp = tempfile::NamedTempFile::new_in(dir)?;
    let plan = job.compile()?;
    let (_, rows) = source(job, archives)?;
    let mut engine = Engine::new(job, &plan);
    let mut w = csv::Writer::from_writer(temp.as_file());
    let slots = plan
        .strategy
        .indicators
        .iter()
        .map(|d| plan.library.slot(&d.id))
        .collect::<Result<Vec<_>>>()?;
    let mut header = [
        "ts",
        "visible_at",
        "close",
        "signal",
        "allowed",
        "orders",
        "fills",
    ]
    .map(str::to_owned)
    .to_vec();
    header.extend(
        plan.strategy
            .indicators
            .iter()
            .map(|d| format!("cur.{}", d.id)),
    );
    w.write_record(header)?;
    let mut count = 0;
    for bar in rows {
        let bar = bar?;
        let decision = replay_step(&mut engine, job, &plan, bar)?;
        if job.data.trade_from.is_some_and(|t| bar.ts < t)
            || (!all_samples && bar.ts % i64::from(job.strategy.period_secs) != 0)
        {
            continue;
        }
        let (side, allowed) = if let Some(s) = decision.signal {
            (
                match s.side {
                    Side::Long => "long",
                    Side::Short => "short",
                },
                if s.allowed { "1" } else { "0" },
            )
        } else {
            ("", "")
        };
        let head = [
            bar.ts.to_string(),
            bar.visible().to_string(),
            bar.close.to_string(),
            side.to_owned(),
            allowed.to_owned(),
            decision.orders.len().to_string(),
            decision.fills.len().to_string(),
        ];
        w.write_record(head.into_iter().chain(slots.iter().map(|&id| {
            engine
                .current_factor(id)
                .map(|x| x.to_string())
                .unwrap_or_default()
        })))?;
        count += 1;
    }
    w.flush()?;
    drop(w);
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output)
        .context("无法发布因子跟踪文件")?;
    Ok(count)
}
