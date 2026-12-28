use anyhow::{Context, Result, ensure};
use quantxzemo::{
    config::Job,
    storage::{read_json, write_json},
    strategy::script::{self, Compiled, Parameters},
    workbench::catalog::Catalog,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn is_script(file: &Path) -> bool {
    file.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("qxs"))
}

fn catalog(factors: Option<PathBuf>) -> Result<Catalog> {
    let mut c = Catalog::default();
    if let Some(path) = factors {
        c.library(read_json(&path)?).context("指定的因子库无效")?;
    }
    Ok(c)
}

pub fn load(file: &Path, params: Vec<String>, factors: Option<PathBuf>) -> Result<Compiled> {
    let mut options = Parameters::new();
    for param in params {
        let (name, value) = param.split_once('=').context("--param 应为 名称=数值")?;
        ensure!(
            options
                .insert(
                    name.to_owned(),
                    serde_json::from_str(value).context("--param 请使用数字、true 或 false")?
                )
                .is_none(),
            "重复覆盖参数 {name}"
        );
    }
    let source = fs::read_to_string(file).with_context(|| format!("读取 {}", file.display()))?;
    script::compile(&source, &catalog(factors)?.indicator_catalog, &options)?.editable(&source)
}

pub fn compile(
    file: PathBuf,
    params: Vec<String>,
    output: Option<PathBuf>,
    native: bool,
    market: Option<PathBuf>,
    factors: Option<PathBuf>,
) -> Result<()> {
    let result = load(&file, params, factors)?;
    if let Some(source) = market {
        let destination = output.context("--market 需要 --output")?;
        let mut job: Job = read_json(&source)?;
        let compiled = result.native()?;
        job.strategy = compiled.strategy;
        job.simulation = compiled.simulation.context("缺少模拟成本")?;
        // Never carry a previous strategy's sizing benchmark into a new plan.
        job.basis = None;
        let plan = job.compile().context("行情任务与新脚本不兼容")?;
        let dir = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temp = tempfile::NamedTempFile::new_in(dir)?;
        let mut w = std::io::BufWriter::new(temp.as_file());
        serde_json::to_writer(&mut w, &job)?;
        w.flush()?;
        drop(w);
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&destination)
            .with_context(|| format!("创建 {}", destination.display()))?;
        println!("{}", serde_json::to_string_pretty(&plan.inspect())?);
        return Ok(());
    }
    let data = if native {
        serde_json::to_value(result.native()?)?
    } else {
        result.document()
    };
    if let Some(path) = output {
        write_json(&path, &data)?;
        println!("{}", serde_json::to_string_pretty(&result.inspection)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&data)?)
    }
    Ok(())
}

pub fn source(
    file: Option<PathBuf>,
    preset: Option<String>,
    output: Option<PathBuf>,
    factors: Option<PathBuf>,
) -> Result<()> {
    let catalog = catalog(factors)?;
    let profile = if let Some(path) = file {
        read_json(&path)?
    } else {
        let id = preset.context("请选择预设策略或文件")?;
        catalog
            .find(&id)
            .with_context(|| format!("没有内置策略 {id}"))?
            .clone()
    };
    let text = catalog.script_for(&profile)?;
    if let Some(path) = output {
        let mut f =
            fs::File::create_new(&path).with_context(|| format!("创建 {}", path.display()))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    } else {
        print!("{text}");
    }
    Ok(())
}
