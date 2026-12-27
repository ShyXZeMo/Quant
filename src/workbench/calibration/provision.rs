//! One durable preparation per workspace. Discovery never edits the catalog
//! or redirects a missing binding to a different set of model weights.
mod build;
use super::{dataset::Bundle, home};
use crate::{
    domain::{decode, valid_id},
    exchange::venue::Venue,
    learning::price::train,
    storage::{Store, write_json},
    workbench::catalog::Catalog,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    venue: Venue,
    symbol: String,
    reference: String,
    interval: u32,
}
impl Request {
    fn validate(&self) -> Result<()> {
        self.venue.contract(&self.symbol)?;
        self.venue.contract(&self.reference)?;
        ensure!(self.symbol != self.reference, "参照合约须与交易合约不同");
        ensure!(
            super::feed::native(self.venue.id(), self.interval),
            "请选择该平台支持的原生行情周期"
        );
        Ok(())
    }

    fn matches(&self, path: &Path) -> bool {
        Bundle::market(path).is_ok_and(|b| {
            let m = &b.index;
            m.venue == self.venue.id()
                && m.symbol == self.symbol
                && m.interval == self.interval
                && m.reference.as_ref() == Some(&self.reference)
                && !m.models.is_empty()
                && b.complete()
        })
    }

    fn prepared(&self, dir: &Path, day: Option<i64>) -> bool {
        home::read(&dir.join("training.json"), 4096)
            .ok()
            .and_then(|raw| decode::<Training>(&raw).ok())
            .is_some_and(|meta| {
                meta.version == train::VERSION
                    && day.is_none_or(|t| meta.prepared.div_euclid(86400) == t.div_euclid(86400))
            })
            && self.matches(dir)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Training {
    version: String,
    prepared: i64,
    model: String,
    from: i64,
    cut: i64,
    samples: usize,
    calibration: usize,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Job {
    request: Request,
    id: String,
    submitted: i64,
    updated: i64,
    phase: String,
    attempts: u8,
    message: Option<String>,
}

fn save(root: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let tmp = root.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = write_json(&tmp, value).and_then(|_| Ok(fs::rename(&tmp, root.join(name))?));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(super) fn is_trained(data: &Bundle) -> bool {
    let i = &data.index;
    home::read(&data.path.join("training.json"), 4096)
        .ok()
        .and_then(|b| decode::<Training>(&b).ok())
        .is_some_and(|m| {
            m.version == train::VERSION
                && m.cut == i.start
                && m.model.len() == 12
                && i.models.first() == Some(&m.cut)
                && i.files
                    .get(&format!("price/{}.json", m.cut))
                    .is_some_and(|hash| hash.starts_with(&m.model))
        })
}

const STATUS: &str = "training-status.json";
fn current(root: &Path) -> Result<Option<Job>> {
    let path = root.join(STATUS);
    if !path.try_exists()? {
        return Ok(None);
    }
    let job: Job = decode(&home::read(&path, 4096)?)?;
    ensure!(
        valid_id(&job.id)
            && job
                .id
                .strip_prefix("public-")
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "数据源任务版本不匹配"
    );
    job.request.validate()?;
    Ok(Some(job))
}
fn library(root: &Path) -> Result<home::Library> {
    if root.join("library.json").try_exists()? {
        home::open(root)
    } else {
        Ok(home::Library::default())
    }
}
fn claim(root: &Path) -> Result<fs::File> {
    fs::create_dir_all(root)?;
    let guard = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("training.lock"))?;
    fs2::FileExt::try_lock_exclusive(&guard).context("本工作区有行情与模型正在准备")?;
    Ok(guard)
}
fn queue(root: &Path, q: Request, now: i64) -> Result<Job> {
    q.validate()?;
    let _guard = claim(root)?;
    if let Some(job) = current(root)?
        && !matches!(job.phase.as_str(), "ready" | "retry" | "failed")
    {
        ensure!(job.request == q, "请等待本工作区上一项训练完成");
        return Ok(job);
    }
    let available = library(root)?;
    // The same market/day on two servers can have different input cutoffs.
    // A fresh local identity prevents an imported binding from resolving by
    // accident. Reuse is based on verified local metadata instead.
    let same = available
        .datasets
        .iter()
        .find(|name| q.prepared(&root.join("datasets").join(name), Some(now)));
    let exists = same.is_some();
    let id = same
        .cloned()
        .unwrap_or_else(|| format!("public-{}", Uuid::new_v4().simple()));
    ensure!(
        exists || available.datasets.len() < 32,
        "本工作区的数据源数量已达上限"
    );
    let job = Job {
        request: q,
        id,
        submitted: now,
        updated: now,
        phase: if exists { "ready" } else { "queued" }.into(),
        attempts: 0,
        message: None,
    };
    save(root, STATUS, &job)?;
    Ok(job)
}

pub(crate) fn status(db: &Store, workspace: &str) -> Value {
    match home::root(db, workspace).and_then(|root| current(&root)) {
        Ok(job) => json!(job),
        Err(_) => json!({"phase":"failed","message":"工作区无法读取模型任务状态，请检查数据目录"}),
    }
}
pub(crate) fn request(db: &Store, a: &Access, q: Request) -> Result<Value> {
    ensure!(a.can_write(), "只读工作区不能生成模型");
    let _guard = db.write_guard()?;
    let root = home::root(db, &a.workspace)?;
    q.validate()?;
    if let Some(job) = current(&root)?
        && job.request == q
        && !matches!(job.phase.as_str(), "ready" | "retry" | "failed")
    {
        return Ok(json!(job));
    }
    Ok(json!(queue(&root, q, Utc::now().timestamp())?))
}

async fn execute(db: &Store, root: &Path, mut job: Job) -> Result<()> {
    let _guard = claim(root)?;
    let Some(latest) = current(root)? else {
        return Ok(());
    };
    if latest.id != job.id || latest.updated != job.updated || latest.phase != job.phase {
        return Ok(());
    }
    let path = root.join("datasets").join(&job.id);
    job.attempts = job.attempts.saturating_add(1);
    job.message = None;
    let phase = |phase: &str| -> Result<()> {
        save(
            root,
            STATUS,
            &Job {
                phase: phase.into(),
                updated: Utc::now().timestamp(),
                ..job.clone()
            },
        )
    };
    let result = async {
        build::run(&path, &job.request, phase).await?;
        let _write = db.write_guard()?;
        let mut index = library(root)?;
        if !index.datasets.contains(&job.id) {
            ensure!(index.datasets.len() < 32, "数据源数量已达上限");
            index.datasets.push(job.id.clone());
            save(root, "library.json", &index)?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    job.updated = Utc::now().timestamp();
    match result {
        Ok(()) => {
            job.phase = "ready".into();
            if let Ok(meta) = home::read(&path.join("training.json"), 4096)
                && let Ok(info) = decode::<Training>(&meta)
            {
                println!(
                    "公开行情模型已生成 {} · {}，等待策略选择",
                    info.version, info.model
                );
            }
        }
        Err(e) => {
            let reason = match current(root)?
                .as_ref()
                .map(|s| s.phase.as_str())
                .unwrap_or_default()
            {
                "contract" => "交易所合约信息不可用，请核对平台和合约",
                "history" => "交易所公开合约、参照合约或现货行情未覆盖训练时段",
                "prices" => "采样行情、标记价或资金费未齐",
                "training" => "训练样本不足或模型校验未通过",
                _ => "无法登记数据源，请检查工作区索引",
            };
            eprintln!("工作区公开行情训练暂缓 {e:#}");
            job.phase = if job.attempts < 3 { "retry" } else { "failed" }.into();
            job.message = Some(reason.into());
        }
    }
    save(root, STATUS, &job)
}

// An imported profile can refer to a source which exists on another machine.
// Prepare a compatible public option, never rename it to the missing ID.
async fn discover(db: &Store, a: &Access, root: &Path) -> Result<Option<Request>> {
    let catalog = Catalog::load(db, a, None).await?;
    let index = library(root)?;
    for p in catalog
        .factor_profiles
        .iter()
        .chain(&catalog.managed_profiles)
        .chain(&catalog.profiles)
    {
        let projection = &p["projection"];
        let Some(id) = projection["dataset"].as_str() else {
            continue;
        };
        if index.datasets.iter().any(|s| s == id)
            && Bundle::market(&root.join("datasets").join(id)).is_ok_and(|m| m.complete())
        {
            continue;
        }
        let m = &projection["context"];
        let (Some(symbol), Some(name)) = (m["contract"].as_str(), m["venue"].as_str()) else {
            continue;
        };
        let venue: Venue = name.parse()?;
        let reference =
            p["components"]["screen"]["reference"]
                .as_str()
                .unwrap_or(if symbol == "BTC_USDT" {
                    "ETH_USDT"
                } else {
                    "BTC_USDT"
                });
        let native = if venue == Venue::Gate { 10 } else { 60 };
        let interval = m["interval"]
            .as_u64()
            .filter(|v| matches!(v, 60 | 300))
            .map_or(native, |v| v as u32);
        let q = Request {
            venue,
            symbol: symbol.into(),
            reference: reference.into(),
            interval,
        };
        if q.validate().is_err() {
            continue;
        }
        let ready = index
            .datasets
            .iter()
            .any(|id| q.prepared(&root.join("datasets").join(id), None));
        if !ready {
            return Ok(Some(q));
        }
    }
    // A deployment may also prepare an initial public source for its first
    // administrator. No model files or training history cross workspaces.
    if index.datasets.is_empty()
        && let Ok(raw)=std::env::var("QUANTXZEMO_INITIAL_SOURCE")
        && !raw.trim().is_empty()
        && sqlx::query_scalar::<_,bool>(
          "SELECT EXISTS(SELECT 1 FROM accounts a JOIN administrators x ON a.workspace=x.workspace
            WHERE a.workspace=? AND a.created=(SELECT MIN(created) FROM accounts))")
          .bind(&a.workspace).fetch_one(&db.auth).await? {
        let requested:Request=decode(raw.as_bytes())?;
        requested.validate()?;
        return Ok(Some(requested));
    }
    Ok(None)
}
async fn process(db: &Store, workspace: String, scan: bool) -> Result<()> {
    let root = home::root(db, &workspace)?;
    let job = current(&root)?;
    let now = Utc::now().timestamp();
    let job = match job {
        Some(job) if job.phase == "failed" => return Ok(()),
        Some(job) if job.phase == "retry" && now - job.updated < 180 => return Ok(()),
        Some(job) if job.phase != "ready" => job,
        _ if scan => {
            let a = Access {
                workspace,
                role: "editor".into(),
            };
            let Some(q) = discover(db, &a, &root).await? else {
                return Ok(());
            };
            queue(&root, q, now)?
        }
        _ => return Ok(()),
    };
    if job.phase != "ready" {
        execute(db, &root, job).await?;
    }
    Ok(())
}
pub(super) async fn worker(db: &Store) {
    let mut scan = 0;
    loop {
        let now = Utc::now().timestamp();
        if let Ok(names) = sqlx::query_scalar::<_, String>("SELECT workspace FROM accounts")
            .fetch_all(&db.auth)
            .await
        {
            for workspace in names {
                if let Err(e) = process(db, workspace, now >= scan).await {
                    eprintln!("数据源准备暂缓 {e:#}");
                }
            }
        }
        if now >= scan {
            scan = now + 120;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
