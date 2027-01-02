#![forbid(unsafe_code)]
use anyhow::{Context, Result};
mod cli;
use clap::Parser;
use cli::{Cli, Command, default_data};
use quantxzemo::{
    api, backtest,
    config::{JOB_FORMAT, Job},
    domain::{Bar, decode},
    jobs,
    market::{archive, collector},
    storage::{Store, read_json, write_json},
    strategy::{Plan, import_strategy, layers::Profile as CalibratedProfile},
    workbench::calibration,
};
use std::fs;

fn main() -> Result<()> {
    // Parse before constructing the runtime and the command future. On
    // Windows the debug CLI parser alone needs much of the main stack.
    run(Cli::parse())
}

#[tokio::main(worker_threads = 2)]
async fn run(cli: Cli) -> Result<()> {
    #[cfg(target_os = "linux")]
    let explicit_data = cli.data.clone();
    let data_root = cli.data.unwrap_or_else(default_data);
    let root = data_root.join("market/parquet");
    match cli.command.unwrap_or(Command::Web {
        listen: "127.0.0.1:8787".parse()?,
        web_dir: None,
        no_open: false,
        no_worker: false,
        no_runner: false,
    }) {
        Command::Web {
            listen,
            web_dir,
            no_open,
            no_worker,
            no_runner,
        } => {
            api::serve(
                Store::open(&data_root).await?,
                listen,
                web_dir,
                !no_open,
                !no_worker,
                !no_runner,
            )
            .await?;
        }
        #[cfg(target_os = "linux")]
        Command::Deploy(config) => Box::pin(config.serve(explicit_data)).await?,
        Command::Runner => {
            let db = Store::open(&data_root).await?;
            let owner = quantxzemo::workbench::supervisor::Supervisor::claim(db).await?;
            println!("QuantXZeMo · 策略执行端已就绪");
            owner.serve().await?;
        }
        Command::Trader(args) => args.execute(Store::open(&data_root).await?).await?,
        Command::Backup {
            output,
            include_accounts,
            summary_only,
            full,
        } => {
            use quantxzemo::storage::backup;
            let m = if summary_only {
                backup::summary_snapshot(&data_root, &output, include_accounts).await?
            } else if full {
                backup::snapshot(&data_root, &output, include_accounts).await?
            } else {
                backup::compact_snapshot(&data_root, &output, include_accounts).await?
            };
            println!(
                "{}备份已校验 · {} 个文件 · {}",
                m.label(),
                m.files.len(),
                output.display()
            );
        }
        Command::CheckBackup { from } => {
            let m = quantxzemo::storage::backup::verify(&from).await?;
            println!("{}备份校验通过 · {} 个文件", m.label(), m.files.len());
        }
        Command::Restore { from, output } => {
            let m = quantxzemo::storage::backup::restore(&from, &output).await?;
            if m.summary_only() {
                println!("历史回测已恢复汇总，重新回测可生成新的成交明细和图表。");
            } else if m.is_compact() {
                println!(
                    "精简备份不含独立行情归档。原报告可查阅，逐根回放或继续原账本前需补齐对应行情。"
                );
            }
            println!(
                "已还原 {} 个文件 · 执行端已禁用 · {}",
                m.files.len(),
                output.display()
            );
        }
        Command::Worker { once } => {
            let db = Store::open(&data_root).await?;
            if once {
                jobs::once(&db).await?;
            } else {
                jobs::worker(db).await;
            }
        }
        Command::Collect {
            instrument,
            interval_secs,
            count,
            end,
            response,
        } => {
            let inst = read_json(&instrument)?;
            let raw = response.as_ref().map(fs::read).transpose()?;
            let request = collector::Request {
                instrument: &inst,
                interval: interval_secs,
                count,
                end,
                response: raw.as_deref(),
            };
            let meta = collector::collect(&Store::open(&data_root).await?, request).await?;
            println!("{}", serde_json::to_string_pretty(&meta)?);
            eprintln!("历史回放假设 K 线收盘即已知，成交量采用基础币数量。");
        }
        Command::Events { file } => {
            let events: Vec<_> = read_json(&file)?;
            let count = collector::publish_events(&Store::open(&data_root).await?, &events).await?;
            println!("新增 {count} 项公共事件");
        }
        Command::Calibrate { spec, input } => {
            let v: serde_json::Value = read_json(&spec)?;
            let update = calibration::synchronize(v.get("profile").unwrap_or(&v), &input).await?;
            println!("{}", serde_json::to_string_pretty(&update)?);
        }
        Command::Trace {
            spec,
            output,
            all_samples,
        } => {
            let job: Job = read_json(&spec)?;
            let n = backtest::trace(&job, &root, &output, all_samples)?;
            println!("已导出 {n} 行因子跟踪 · {}", output.display());
        }
        Command::Backtest {
            spec,
            offline: _,
            input,
            param,
            factors,
            from,
            until,
            output,
            resume,
        } => {
            let summary = if let Some(input) = input {
                anyhow::ensure!(resume.is_none(), "校准归档不支持增量续算");
                let bytes = if cli::script::is_script(&spec) {
                    let compiled = cli::script::load(&spec, param, factors)?;
                    anyhow::ensure!(
                        calibration::selected(&compiled.profile)
                            || compiled.profile["execution_modules"]
                                .get("calibrated")
                                .is_some(),
                        "普通策略请先用 compile --market 绑定行情任务，再运行 backtest"
                    );
                    serde_json::to_vec(&compiled.document())?
                } else {
                    anyhow::ensure!(
                        param.is_empty() && factors.is_none(),
                        "--param 和 --factors 只用于 QXS 源码"
                    );
                    fs::read(&spec)?
                };
                let v: serde_json::Value = decode(&bytes)?;
                let draft = v.get("profile").unwrap_or(&v);
                if calibration::selected(draft) {
                    calibration::offline(draft, &input, &output, from, until)?
                } else {
                    let profile = CalibratedProfile::from_document(&bytes)?;
                    let bounds = &profile.execution_modules.calibrated;
                    let job = backtest::calibrated::snapshot(
                        &profile,
                        from.unwrap_or(bounds.start),
                        until.unwrap_or(bounds.until),
                    )?;
                    backtest::calibrated::run(&job, &input, &output, |_, _| Ok(()))?
                }
            } else {
                anyhow::ensure!(
                    !cli::script::is_script(&spec),
                    "精细分仓源码需要 --input 归档目录，普通策略请使用 compile --market 生成行情任务"
                );
                let job: Job = read_json(&spec)?;
                backtest::run(&job, &root, &output, resume.as_deref(), |_, _| Ok(()))?
            };
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::Scan { spec, grid, output } => {
            let trials =
                backtest::scan::run(read_json(&spec)?, &read_json(&grid)?, &root, &output)?;
            println!(
                "扫描 {} 组，结果保存在 {}",
                trials.len(),
                output.join("ranking.json").display()
            );
        }
        Command::Verify { report } => {
            let manifest = backtest::verify(&report)?;
            println!("校验通过 · {} 个文件", manifest.files.len());
        }
        Command::Compile {
            file,
            param,
            output,
            native,
            market,
            factors,
        } => cli::script::compile(file, param, output, native, market, factors)?,
        Command::Source {
            file,
            preset,
            output,
            factors,
        } => cli::script::source(file, preset, output, factors)?,
        Command::Import { file, output } => {
            let result = if cli::script::is_script(&file) {
                cli::script::load(&file, vec![], None)?.native()?
            } else {
                import_strategy(&fs::read(file)?)?
            };
            if let Some(path) = output {
                write_json(&path, &result)?;
            }
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::Validate { strategy } => {
            if cli::script::is_script(&strategy) {
                let result = cli::script::load(&strategy, vec![], None)?;
                println!("{}", serde_json::to_string_pretty(&result.inspection)?);
                return Ok(());
            }
            let bytes = fs::read(strategy)?;
            let input: serde_json::Value = decode(&bytes)?;
            let draft = input.get("profile").unwrap_or(&input);
            if calibration::selected(draft) {
                let c = calibration::compile(draft)?;
                println!(
                    "策略 {} 通过 · 本机行情和模型将在回测时核验",
                    c.plan.strategy.id
                );
                return Ok(());
            }
            if input["execution_modules"].get("calibrated").is_some()
                || input["profile"]["execution_modules"]
                    .get("calibrated")
                    .is_some()
            {
                let p = CalibratedProfile::from_document(&bytes)?;
                p.validate()?;
                println!("校准分仓策略 {} 结构校验通过，行情指纹将在回测时验证", p.id);
                return Ok(());
            }
            let plan = if input["format"] == JOB_FORMAT {
                let job: Job = decode(&bytes)?;
                if job.strategy.calibrated.is_some() {
                    backtest::calibrated::validate(&job)?;
                    println!("校准分仓快照结构校验通过");
                    return Ok(());
                }
                let plan = job.compile()?;
                if job.data.archive.is_some() {
                    let _ = backtest::source(&job, &root)?;
                }
                plan
            } else {
                Plan::compile(&import_strategy(&bytes)?.strategy)?
            };
            println!("{}", serde_json::to_string_pretty(&plan.inspect())?);
        }
        Command::Archive { spec, csv, output } => {
            let _guard = quantxzemo::storage::database::lock(&data_root, false)?;
            let mut job: Job = read_json(&spec)?;
            let data = &mut job.data;
            let archive = if let Some(path) = csv {
                let mut reader = csv::Reader::from_path(path).context("无法读取行情 CSV")?;
                archive::create(
                    &root,
                    &job.instrument,
                    data.interval_secs,
                    reader.deserialize::<Bar>().map(|v| v.map_err(Into::into)),
                )?
            } else {
                archive::create(
                    &root,
                    &job.instrument,
                    data.interval_secs,
                    data.bars.drain(..).map(Ok),
                )?
            };
            data.bars.clear();
            data.archive = Some(archive.id.clone());
            job.compile()?;
            write_json(&output, &job)?;
            println!("{}", serde_json::to_string_pretty(&archive)?);
        }
    }
    Ok(())
}
