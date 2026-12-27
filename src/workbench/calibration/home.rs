//! Operator-owned directories. HTTP requests provide identifiers only.
//! An optional local root is scoped by the full workspace digest. It is never
//! inferred from a username, role, default account or browser session.
use super::{dataset::Bundle, provision::Training};
use crate::{
    domain::{decode, valid_id},
    storage::Store,
    workbench::catalog::Catalog,
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Root {
    root: PathBuf,
}
#[derive(Default, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Library {
    pub profiles: Vec<String>,
    #[serde(default)]
    pub replacements: Vec<String>,
    pub datasets: Vec<String>,
}

pub(super) fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    let file = fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "数据源必须是普通文件");
    file.take(limit + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= limit, "本机配置超出限制");
    Ok(buf)
}
pub(super) fn root(db: &Store, ws: &str) -> Result<PathBuf> {
    let path = db.root.join("strategy-home.json");
    if !path.try_exists()? {
        return Ok(db.workspace(ws).join("learning"));
    }
    let cfg: Root = decode(&read(&path, 8192)?)?;
    ensure!(cfg.root.is_absolute(), "本机策略目录必须为绝对路径");
    Ok(cfg.root.join(hex::encode(Sha256::digest(ws.as_bytes()))))
}

pub(super) fn open(root: &Path) -> Result<Library> {
    let catalog: Library = decode(&read(&root.join("library.json"), 16384)?)?;
    ensure!(
        catalog.profiles.len() <= 64
            && catalog.datasets.len() <= 32
            && catalog.replacements.len() <= catalog.profiles.len()
            && catalog
                .replacements
                .iter()
                .all(|k| catalog.profiles.contains(k))
            && catalog
                .profiles
                .iter()
                .chain(&catalog.datasets)
                .all(|k| valid_id(k)),
        "本机策略索引无效"
    );
    Ok(catalog)
}

pub(super) fn load_profile(dir: &Path, key: &str) -> Result<Value> {
    let draft: Value = decode(&read(&dir.join(format!("{key}.json")), 262144)?)?;
    ensure!(draft["id"] == key, "本机策略标识不匹配");
    Ok(draft)
}

/// Only an explicitly listed immutable predecessor can change buckets.
/// Compare the complete profile before replacing it in a temporary catalog.
/// An edited or removed item and every historical revision remain untouched.
fn attach_one(dir: &Path, key: &str, replace: bool, catalog: &mut Catalog) -> Result<()> {
    if replace {
        let Some(current) = catalog.find(key) else {
            return Ok(());
        };
        if catalog.active["id"] == key
            || !super::super::calibrated::selected(current)
            || current != &load_profile(&dir.join("previous"), key)?
        {
            return Ok(());
        }
        let next = load_profile(&dir.join("profiles"), key)?;
        ensure!(super::selected(&next), "替换项必须保留历史撮合限制");
        let mut temp = catalog.clone();
        temp.remove(key)?;
        temp.put(next, true)?;
        *catalog = temp;
    } else if catalog.find(key).is_none() {
        catalog.put(load_profile(&dir.join("profiles"), key)?, true)?;
    }
    Ok(())
}

/// Remember first discovery in the next ordinary revision. Startup and
/// read-only visits never write to the user's database.
pub(crate) fn attach(db: &Store, ws: &str, catalog: &mut Catalog) {
    let Ok(dir) = root(db, ws) else {
        return;
    };
    let Ok(index) = open(&dir) else {
        return;
    };
    let mut seen = catalog
        .options
        .get("local_profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for key in index.profiles {
        if !seen.iter().any(|row| row.as_str() == Some(&key))
            && attach_one(&dir, &key, index.replacements.contains(&key), catalog).is_ok()
        {
            seen.push(key.into());
        }
    }
    if !seen.is_empty() {
        catalog
            .options
            .insert("local_profiles".into(), Value::Array(seen));
    }
}

/// Metadata only. No credentials, paths, coefficients or training records.
pub(crate) fn library(db: &Store, ws: &str) -> Value {
    let Ok(dir) = root(db, ws) else {
        return json!([]);
    };
    let Ok(idx) = open(&dir) else {
        return json!([]);
    };
    let rows = idx
        .datasets
        .iter()
        .filter_map(|id| {
            let path = dir.join("datasets").join(id);
            let data=Bundle::market(&path).ok()?;
            if !data.complete(){return None;}
            let public_history=super::history_model::eligible(&data).then(||{
                let now=chrono::Utc::now().timestamp();
                json!({"gate":super::historical::floor("gate", now), "default":super::historical::floor("",now)})
            });
            let m=data.index;
            let spec=read(&path.join("instrument.json"),16384).ok()
                .and_then(|bytes|decode::<crate::domain::Instrument>(&bytes).ok())
                .filter(|inst|inst.validate().is_ok() && inst.symbol==m.symbol && inst.exchange==m.venue);
            let training=read(&path.join("training.json"),4096).ok()
                .and_then(|bytes|decode::<Training>(&bytes).ok());
            Some(json!({
                "id":id,"venue":m.venue,"symbol":m.symbol,"interval":m.interval,
                "reference":m.reference,"start":m.start,"until":m.until,
                "refresh":m.refresh.is_some(),"realtime":m.refresh.is_some()&&super::feed::capable(&m.venue,m.interval),"prices":!m.models.is_empty(),
                "tick_size":spec.as_ref().map(|i|i.tick_size),"lot_size":spec.as_ref().map(|i|i.units()),
                "training":training,"public_history":public_history,"labels":m.files.contains_key("outcomes.bin")
            }))
        })
        .collect();
    Value::Array(rows)
}
