use super::library;
use crate::{
    domain::{valid_id, valid_name},
    strategy::{Indicator, Library},
};
use crate::{storage::Store, workspace::Access};
use anyhow::{Context, Result, ensure};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static DEFAULTS: LazyLock<Catalog> =
    LazyLock::new(|| super::presets::build().expect("bundled strategies"));

// Revision 0 is also an export boundary for the pre-QXS templates. Keep
// their archived bytes (including historical score cards) addressable while
// the current editable defaults and new profiles come from compiled scripts.
static REVISION_ZERO: LazyLock<Catalog> = LazyLock::new(|| {
    let mut c = Catalog::default();
    let original = super::presets::original();
    for p in c.factor_profiles.iter_mut().chain(&mut c.managed_profiles) {
        if let Some(archived) = p["id"].as_str().and_then(|id| original.find(id)) {
            p.clone_from(archived);
        }
    }
    c.active = original.active;
    if let Some(v) = original.options.get("active_fingerprint") {
        c.options.insert("active_fingerprint".into(), v.clone());
    }
    c.refresh();
    c
});

static EDITABLE: LazyLock<Catalog> = LazyLock::new(|| {
    let mut c = Catalog::default();
    c.normalize();
    c
});

#[derive(Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub revision: u64,
    pub profiles: Vec<Value>,
    pub factor_profiles: Vec<Value>,
    pub managed_profiles: Vec<Value>,
    pub active: Value,
    pub indicator_catalog: Vec<Indicator>,
    pub factor_groups: Vec<Group>,
    #[serde(flatten)]
    pub options: BTreeMap<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub outputs: Vec<String>,
}

#[derive(Deserialize)]
pub struct LibraryUpdate {
    pub indicator_catalog: Vec<Indicator>,
    pub factor_groups: Vec<Group>,
    #[serde(default)]
    pub renames: BTreeMap<String, String>,
}

impl Default for Catalog {
    fn default() -> Self {
        DEFAULTS.clone()
    }
}

// Canonical JSON digests of the four 0.3.2 factory templates.
fn preset_revision(p: &Value) -> Option<&str> {
    let id = p.get("id")?.as_str()?;
    let digest = match id {
        "ETH-A1" => "99163ac43c9262e4bf652f32e9884c5a0a503f976d69ac1c56969c79aa903f4b",
        "ETH-A1-FULL" => "c1719aa861c8c4c00109321e9fd8f44872cc76fe4d2daa2124d120e5e1e00d5c",
        "ETH-A1-MARGIN-200" => "5c891753d16febb70b3ceca3716c93bcb7928c6e3b34fb176ae044b54f3c6de9",
        "ETH-A1-NATIVE" => "6c60851592e336775d54c3eb249ddf0ff521f9d26617effceb6f10cbb7e16991",
        _ => return None,
    };
    (crate::domain::fingerprint(p).ok()? == digest).then_some(id)
}

// Compare the projected view with an old revision only when one side was
// converted. Keep the original creation time and the original export bytes.
fn same_version(a: &Value, b: &Value) -> bool {
    // QXS prints integral weights as either 1 or 1.0. The numeric value
    // matters for version history, while the stored export stays untouched.
    if crate::strategy::script::equal(a, b) {
        return true;
    }
    let (old, new) = match (a["rules"].is_object(), b["rules"].is_object()) {
        (false, true) => (a, b),
        (true, false) => (b, a),
        _ => return false,
    };
    let fallback = new["rules"]["contract"].as_str().unwrap_or("ETH_USDT");
    super::recipe::normalize(old, fallback)
        .ok()
        .flatten()
        .as_ref()
        .is_some_and(|projected| crate::strategy::script::equal(projected, new))
}

impl Catalog {
    pub async fn load(db: &Store, a: &Access, revision: Option<u64>) -> Result<Self> {
        if revision == Some(0) {
            return Ok(REVISION_ZERO.clone());
        }
        let item:Option<String>=sqlx::query_scalar("SELECT content FROM desk_versions WHERE workspace=? AND (? IS NULL OR revision=?) ORDER BY revision DESC LIMIT 1")
            .bind(&a.workspace).bind(revision.map(|r|r as i64)).bind(revision.map(|r|r as i64)).fetch_optional(&db.app).await?;
        match item {
            Some(s) => {
                let mut catalog: Self = serde_json::from_str(&s)?;
                if let Some(features) = DEFAULTS.options.get("event_features") {
                    catalog
                        .options
                        .insert("event_features".into(), features.clone());
                }
                if revision.is_none() {
                    catalog.upgrade_presets()?;
                    library::install(&mut catalog)?;
                    if !catalog.options.contains_key("indicator_snapshots") {
                        catalog.refresh();
                    }
                    super::calibration::attach(db, &a.workspace, &mut catalog);
                    catalog.normalize();
                    // Older workspaces stored a copy of the research defaults.
                    // Leave the actual strategy, revision and archived jobs alone.
                    if let Some(Value::Object(defaults)) =
                        catalog.options.get_mut("research_defaults")
                    {
                        for entry in defaults.values_mut().filter(|v| v.is_object()) {
                            entry["initial_usdt"] = json!(super::replay::HISTORY_CAPITAL);
                        }
                    }
                }
                Ok(catalog)
            }
            None if revision.is_none() => {
                let mut catalog = EDITABLE.clone();
                super::calibration::attach(db, &a.workspace, &mut catalog);
                catalog.normalize();
                Ok(catalog)
            }
            _ => anyhow::bail!("找不到该版本"),
        }
    }
    // Only replace factory snapshots. Edited profiles, copies, explicit
    // deletions and pinned historical revisions keep their original meaning.
    fn upgrade_presets(&mut self) -> Result<()> {
        let version = self
            .options
            .get("staged_version")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        if version >= 2 {
            return Ok(());
        }
        let current = DEFAULTS.find("ETH-A1").context("缺少内置联动分仓策略")?;
        if version == 0 && self.find("ETH-A1").is_none() {
            self.managed_profiles.insert(0, current.clone());
        }
        for rows in [&mut self.factor_profiles, &mut self.managed_profiles] {
            rows.retain_mut(|p| match preset_revision(p) {
                Some("ETH-A1") => {
                    *p = current.clone();
                    true
                }
                Some(_) => false,
                None => true,
            });
        }
        if preset_revision(&self.active).is_some() {
            self.active = self
                .find("ETH-A1")
                .or_else(|| self.find("baseline"))
                .cloned()
                .unwrap_or_default();
        }
        self.options.insert("staged_version".into(), json!(2));
        self.refresh();
        Ok(())
    }

    /// The unique workspace revision prevents silent overwrites by other
    /// tabs or external clients. A stale revision is a recoverable conflict.
    pub(crate) async fn commit(
        self,
        db: &Store,
        a: &Access,
        expected: u64,
        changed: String,
    ) -> Result<Option<Self>> {
        self.publish(db, a, expected, changed, &[]).await
    }

    pub(crate) async fn delete(
        self,
        db: &Store,
        a: &Access,
        expected: u64,
        id: &str,
    ) -> Result<Option<Self>> {
        self.delete_many(db, a, expected, &[id]).await
    }

    pub(crate) async fn delete_many(
        mut self,
        db: &Store,
        a: &Access,
        expected: u64,
        ids: &[&str],
    ) -> Result<Option<Self>> {
        if self.revision != expected {
            return Ok(None);
        }
        ensure!(
            (1..=32).contains(&ids.len()),
            "一次须指定 1 到 32 个策略 ID"
        );
        for id in ids {
            self.remove(id)?;
        }
        self.publish(db, a, expected, format!("删除策略 {}", ids.join("、")), ids)
            .await
    }

    async fn publish(
        self,
        db: &Store,
        a: &Access,
        expected: u64,
        changed: String,
        deletions: &[&str],
    ) -> Result<Option<Self>> {
        ensure!(a.can_write(), "当前工作区只读");
        let mut c = self;
        if c.revision != expected {
            return Ok(None);
        }
        c.revision += 1;
        c.normalize();
        c.refresh();
        let data = serde_json::to_string(&c)?;
        if data.len() > 4 * 1024 * 1024 {
            anyhow::bail!("工作区配置超过 4 MiB");
        }
        let _guard = db.write_guard()?;
        // Serialize the task check with launches. A stale UI, a hidden report
        // or a short task list must not bypass the account's in-use guard.
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        for &id in deletions {
            let query = format!(
                "WITH checked_receipts AS (SELECT * FROM desk_reviewed_receipts), pending AS ({})
                SELECT EXISTS (
                    SELECT 1 FROM desk_tasks t
                    LEFT JOIN desk_direct d ON d.id=t.direct_id AND d.workspace=t.workspace
                    LEFT JOIN desk_runs r ON r.job_id=t.job_id AND r.workspace=t.workspace
                    WHERE t.workspace=? AND (t.state IN ('starting','running','reconcile')
                        OR EXISTS (SELECT 1 FROM pending x WHERE x.task_id=t.id))
                    AND coalesce(json_extract(d.summary,'$.profile_id'),
                                 json_extract(d.metadata,'$.profile.id'),
                                 json_extract(r.metadata,'$.profile.id'))=?
                )",
                crate::storage::upgrade::PENDING
            );
            let used: bool = sqlx::query_scalar(&query)
                .bind(&a.workspace)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
            ensure!(
                !used,
                "该策略有启动中、运行中或待对账的任务，请先在运行页处理"
            );
        }
        let written=sqlx::query("INSERT INTO desk_versions(workspace,revision,changed,content) VALUES(?,?,?,?) ON CONFLICT(workspace,revision) DO NOTHING")
        .bind(&a.workspace).bind(c.revision as i64).bind(changed).bind(data).execute(&mut *tx).await?;
        tx.commit().await?;
        if written.rows_affected() != 1 {
            return Ok(None);
        }
        Ok(Some(c))
    }

    // A catalog revision can change the active selection or other profiles. Compare
    // the stored profile itself so those edits are not presented as new versions.
    pub(crate) async fn profile_versions(db: &Store, a: &Access, id: &str) -> Result<Vec<Value>> {
        ensure!(valid_id(id) && id.len() <= 48, "策略 ID 无效");
        let mut snapshots = sqlx::query_as::<_, (i64, i64, Option<String>)>(
            "SELECT revision, created, COALESCE(
                (SELECT value FROM json_each(content, '$.factor_profiles') WHERE value->>'id' = ?2),
                (SELECT value FROM json_each(content, '$.profiles') WHERE value->>'id' = ?2),
                (SELECT value FROM json_each(content, '$.managed_profiles') WHERE value->>'id' = ?2)
             ) FROM desk_versions WHERE workspace = ?1 ORDER BY revision DESC LIMIT 100",
        )
        .bind(&a.workspace)
        .bind(id)
        .fetch(&db.app);
        let mut entries = Vec::new();
        let mut newer: Option<(i64, i64, Value)> = None;
        let mut oldest = 0;
        while let Some((revision, created, raw)) = snapshots.try_next().await? {
            let profile = raw
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            if let Some((rev, time, ref data)) = newer
                && profile.as_ref().is_none_or(|p| !same_version(p, data))
            {
                entries.push(json!({"revision":rev, "created":time, "name":data["name"],"strategy_fingerprint":super::report::strategy_fingerprint(data)}));
            }
            newer = profile.map(|p| (revision, created, p));
            oldest = revision;
        }
        let factory = REVISION_ZERO.find(id);
        if let Some((revision, created, data)) = newer
            && (oldest > 1 || factory.is_none_or(|p| !same_version(p, &data)))
        {
            entries.push(json!({"revision":revision, "created":created, "name":data["name"], "boundary":oldest > 1,"strategy_fingerprint":super::report::strategy_fingerprint(&data)}));
        }
        if let Some(data) = factory {
            entries.push(json!({"revision":0, "name":data["name"],"strategy_fingerprint":super::report::strategy_fingerprint(data)}));
        }
        Ok(entries)
    }

    pub fn find(&self, id: &str) -> Option<&Value> {
        self.factor_profiles
            .iter()
            .chain(&self.profiles)
            .chain(&self.managed_profiles)
            .find(|p| p["id"] == id)
    }
    pub(crate) fn templates() -> Vec<Value> {
        EDITABLE
            .factor_profiles
            .iter()
            .chain(&EDITABLE.managed_profiles)
            .chain(&EDITABLE.profiles)
            .filter(|p| p["rules"].is_object() && p["id"] != "baseline")
            .cloned()
            .collect()
    }

    pub fn script_for(&self, p: &Value) -> Result<String> {
        let draft = self.editable(p.get("profile").unwrap_or(p).clone())?;
        if let Some(text) = super::presets::original_source(self, &draft) {
            return Ok(text.to_owned());
        }
        crate::strategy::script::render(&draft, &self.indicator_catalog)
    }

    pub(crate) fn editable(&self, p: Value) -> Result<Value> {
        let fallback = self
            .options
            .get("paper_symbol")
            .and_then(Value::as_str)
            .unwrap_or("ETH_USDT");
        Ok(super::recipe::normalize(&p, fallback)?.unwrap_or(p))
    }

    pub fn put(&mut self, p: Value, create_only: bool) -> Result<()> {
        let p = self.editable(p)?;
        let id = p["id"].as_str().context("缺少策略 ID")?;
        ensure!(
            valid_id(id)
                && id.len() <= 48
                && id != "baseline"
                && p["name"]
                    .as_str()
                    .is_some_and(|n| valid_name(n) && n.chars().count() <= 64),
            "策略名或 ID 无效"
        );
        ensure!(
            !create_only || self.find(id).is_none(),
            "ID 已被占用，请改用其他 ID"
        );
        ensure!(
            serde_json::to_vec(&p)?.len() <= 262144,
            "单个策略超过 256 KiB"
        );
        let rules = p.get("rules");
        let module = p.get("execution_modules").is_some();
        ensure!(
            !self.find(id).is_some_and(|old| old.get("a1_full").is_some()
                || old["execution_modules"].is_object()
                    && old["execution_modules"]["context"].is_null()),
            "历史校准模板只供查阅，请另存副本"
        );
        super::profile::validate(&p)?;
        let lib = rules.unwrap_or(&p).get("indicator_library");
        if let Some(defs) = lib {
            Library::compile(&serde_json::from_value::<Vec<Indicator>>(defs.clone())?)?;
        }
        if let Some(r) = rules {
            ensure!(
                r["format"] == "gatequant.factors.v1"
                    && r["risk"].is_object()
                    && r["groups"].is_object()
                    && lib.is_some(),
                "因子策略配置不完整"
            );
        } else {
            ensure!(
                module || p.get("direction_score").is_some() || p.get("custom_position").is_some(),
                "策略配置不完整"
            );
        }
        // A stage is optional. Toggling it must never require a new ID.
        // Keep the storage bucket stable for older API readers and history.
        if let Some(slot) = self
            .factor_profiles
            .iter_mut()
            .chain(&mut self.profiles)
            .chain(&mut self.managed_profiles)
            .find(|r| r["id"] == id)
        {
            *slot = p;
        } else {
            ensure!(
                self.profiles.len() + self.factor_profiles.len() + self.managed_profiles.len()
                    < 256,
                "策略数量达到上限"
            );
            if module {
                self.managed_profiles.push(p)
            } else if rules.is_some() {
                self.factor_profiles.push(p)
            } else {
                self.profiles.push(p)
            }
        }
        Ok(())
    }
    pub(crate) fn next_default(&self) -> Option<&str> {
        self.factor_profiles
            .iter()
            .chain(&self.managed_profiles)
            .chain(&self.profiles)
            .find(|row| {
                row["id"] != self.active["id"]
                    && row["id"] != "baseline"
                    && !super::calibrated::selected(row)
                    && row["a1_full"].is_null()
                    && (!row["execution_modules"].is_object()
                        || row["execution_modules"]["context"].is_object())
            })
            .or_else(|| self.find("baseline"))
            .and_then(|row| row["id"].as_str())
    }
    pub(crate) fn select(
        &mut self,
        id: &str,
        symbol: Option<&str>,
        mode: Option<String>,
    ) -> Result<()> {
        let profile = self.find(id).context("找不到指定策略")?.clone();
        ensure!(
            !super::calibrated::selected(&profile),
            "校准归档仅用于历史回测，请到回测页选择"
        );
        let instrument = profile["projection"]["context"]["contract"]
            .as_str()
            .or_else(|| profile["rules"]["contract"].as_str())
            .or(symbol)
            .unwrap_or("ETH_USDT");
        ensure!(valid_id(instrument), "合约代码无效");
        self.options
            .insert("paper_symbol".into(), json!(instrument));
        if let Some(mode) = mode {
            self.options
                .insert("paper_position_mode".into(), json!(mode));
        }
        self.options
            .insert("active_revision".into(), json!(self.revision + 1));
        self.options.insert(
            "active_fingerprint".into(),
            json!(crate::domain::fingerprint(&profile)?),
        );
        self.active = profile;
        Ok(())
    }
    pub fn remove(&mut self, id: &str) -> Result<()> {
        ensure!(
            id != "baseline" && self.find(id).is_some(),
            "无法删除系统基线或不存在的策略"
        );
        if self.active["id"] == id {
            let next = self
                .next_default()
                .context("缺少可替换的默认策略")?
                .to_owned();
            self.select(&next, None, None)?;
        }
        for rows in [
            &mut self.factor_profiles,
            &mut self.profiles,
            &mut self.managed_profiles,
        ] {
            rows.retain(|row| row["id"] != id);
        }
        Ok(())
    }
    pub fn library(&mut self, update: LibraryUpdate) -> Result<()> {
        library::replace(self, update)?;
        for p in self
            .profiles
            .iter()
            .chain(&self.factor_profiles)
            .chain(&self.managed_profiles)
        {
            if p["id"] != "baseline"
                && p["a1_full"].is_null()
                && (p["execution_modules"].is_null()
                    || p["execution_modules"]["context"].is_object())
            {
                super::profile::validate(p).with_context(|| format!("策略「{}」", p["name"]))?;
            }
        }
        Ok(())
    }
    pub fn refresh(&mut self) {
        let mut defaults = BTreeMap::new();
        let mut usage: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut copies: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut archived = vec!["baseline"];
        for p in self
            .factor_profiles
            .iter()
            .chain(&self.managed_profiles)
            .chain(&self.profiles)
        {
            let Some(id) = p["id"].as_str() else { continue };
            if id == "baseline" {
                continue;
            }
            let r = &p["rules"];
            let m = &p["execution_modules"];
            if m.is_object() && m["context"].is_null() {
                archived.push(id)
            }
            let leverage = r["leverage"]
                .as_u64()
                .or_else(|| p["custom_position"]["leverage"].as_u64())
                .or_else(|| m["leverage"].as_u64())
                .or_else(|| m["context"]["leverage"].as_u64())
                .unwrap_or(200);
            defaults.insert(
                id,
                json!({"initial_usdt":super::replay::HISTORY_CAPITAL,"leverage":leverage}),
            );
            // Pinned equivalents are informative only. They must never block
            // renaming or removing a shared definition.
            if let Some(library) = r.get("indicator_library")
                && let Ok(defs) = serde_json::from_value::<Vec<Indicator>>(library.clone())
            {
                for (local, output) in
                    crate::strategy::script::matched(&defs, &self.indicator_catalog)
                {
                    copies
                        .entry(output.id.clone())
                        .or_default()
                        .push(json!({"profile_id":id,"name":p["name"],"local_id":local}));
                }
            }
            if let Some(rows) = p["indicator_library"].as_array() {
                for row in rows {
                    if let Some(key) = row["id"].as_str() {
                        usage
                            .entry(key.to_owned())
                            .or_default()
                            .push(json!({"profile_id":id,"name":p["name"]}));
                    }
                }
            }
        }
        self.options.insert("indicator_usage".into(), json!(usage));
        self.options
            .insert("indicator_snapshots".into(), json!(copies));
        self.options
            .insert("research_defaults".into(), json!(defaults));
        self.options.insert("archive_only".into(), json!(archived));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn removing_the_default_is_a_single_revision_and_keeps_history() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = Store::open(root.path()).await?;
        let a = Access {
            workspace: "del-default".into(),
            role: "editor".into(),
        };
        sqlx::query("INSERT INTO workspaces(id) VALUES(?)")
            .bind(&a.workspace)
            .execute(&db.app)
            .await?;
        let c = Catalog::load(&db, &a, None).await?;
        let id = c.active["id"].as_str().unwrap().to_owned();
        let next = c.next_default().unwrap().to_owned();
        assert_eq!(id, "A3-1");
        assert!(c.clone().delete(&db, &a, 0, "baseline").await.is_err());
        assert!(c.clone().delete(&db, &a, 9, &id).await?.is_none());
        sqlx::raw_sql(
            "INSERT INTO desk_accounts(id,workspace,exchange,environment,label)
             VALUES('a','del-default','gate','paper','Test');
             INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary)
             VALUES ('d','del-default','a',1,json_object('profile',json_object('id','A3-1')),'{}');
             INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow)
             VALUES('t','d','del-default','a','ETH_USDT','running',1);",
        )
        .execute(&db.app)
        .await?;
        assert!(c.clone().delete(&db, &a, 0, &id).await.is_err());
        sqlx::raw_sql(
            "UPDATE desk_tasks SET state='stopped' WHERE id='t';
             INSERT INTO desk_dispatch(task_id,sequence,client_id,state,request)
             VALUES('t',0,'test','unknown','{}');",
        )
        .execute(&db.app)
        .await?;
        assert!(c.clone().delete(&db, &a, 0, &id).await.is_err());
        sqlx::query("UPDATE desk_dispatch SET state='filled' WHERE task_id='t'")
            .execute(&db.app)
            .await?;
        let result = c.clone().delete(&db, &a, 0, &id).await?.unwrap();
        assert!(c.delete(&db, &a, 0, &id).await?.is_none());
        assert_eq!(result.active["id"], next);
        assert_eq!(result.options["active_revision"], 1);
        assert_eq!(
            result.options["active_fingerprint"],
            crate::domain::fingerprint(&result.active)?
        );
        assert!(Catalog::load(&db, &a, None).await?.find(&id).is_none());
        assert!(Catalog::load(&db, &a, Some(0)).await?.find(&id).is_some());
        let mut c = result;
        c.profiles.retain(|p| p["id"] == "baseline");
        c.factor_profiles.retain(|p| p["id"] == next);
        c.managed_profiles.clear();
        c.remove(&next)?;
        assert_eq!(c.active["id"], "baseline");
        Ok(())
    }

    #[tokio::test]
    async fn a1_upgrade_preserves_history_user_edits_and_explicit_deletions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = Store::open(root.path()).await?;
        let a = Access {
            workspace: "upgrade".into(),
            role: "editor".into(),
        };
        sqlx::query("INSERT INTO workspaces(id) VALUES(?)")
            .bind(&a.workspace)
            .execute(&db.app)
            .await?;
        let save = async |mut c: Catalog, revision: i64| -> Result<()> {
            c.revision = revision as u64;
            sqlx::query("INSERT INTO desk_versions(workspace,revision,changed,content) VALUES(?,?,'test',?)")
                .bind(&a.workspace).bind(revision).bind(serde_json::to_string(&c)?).execute(&db.app).await?;
            Ok(())
        };
        let mut old = Catalog::default();
        old.options.remove("staged_version");
        old.managed_profiles.retain(|p| p["id"] != "ETH-A1");
        save(old.clone(), 1).await?;
        assert!(
            Catalog::load(&db, &a, Some(1))
                .await?
                .find("ETH-A1")
                .is_none()
        );
        let mut current = Catalog::load(&db, &a, None).await?;
        assert!(current.find("ETH-A1").is_some());
        assert!(current.find("ETH-A1-MARGIN-200").is_none());
        current.managed_profiles.retain(|p| p["id"] != "ETH-A1");
        save(current, 2).await?;
        assert!(Catalog::load(&db, &a, None).await?.find("ETH-A1").is_none());
        let mut own = super::super::presets::original()
            .find("ETH-A1")
            .unwrap()
            .clone();
        own["name"] = json!("用户已有策略");
        old.managed_profiles.push(own.clone());
        save(old, 3).await?;
        let converted = Catalog::load(&db, &a, None).await?;
        let saved = converted.find("ETH-A1").unwrap();
        assert_eq!(saved["name"], own["name"]);
        assert!(saved["rules"]["scores"].is_object());
        assert!(same_version(saved, &own));
        assert_eq!(
            Catalog::load(&db, &a, Some(3)).await?.find("ETH-A1"),
            Some(&own)
        );
        let history = Catalog::profile_versions(&db, &a, "ETH-A1").await?;
        assert_eq!(history[0]["revision"], 3);
        save(converted, 4).await?;
        assert_eq!(Catalog::profile_versions(&db, &a, "ETH-A1").await?, history);
        assert_eq!(
            Catalog::load(&db, &a, Some(3)).await?.find("ETH-A1"),
            Some(&own)
        );
        Ok(())
    }

    #[test]
    fn corrects_only_the_untouched_previous_factory_profile() -> Result<()> {
        let mut c = Catalog::default();
        let mut previous = super::super::presets::original()
            .find("ETH-A1")
            .unwrap()
            .clone();
        let ctx = previous["execution_modules"]["context"]
            .as_object_mut()
            .unwrap();
        ctx.remove("atr_exits");
        ctx.insert("atr_multiple".into(), json!(2));
        ctx.insert("reward_risk".into(), json!(1.5));
        previous["custom_position"]["atr_multiple"] = json!(2.0);
        let mut copy = previous.clone();
        copy["id"] = json!("my-copy");
        c.managed_profiles = vec![previous.clone(), copy.clone()];
        c.active = previous.clone();
        c.options.insert("staged_version".into(), json!(1));
        c.upgrade_presets()?;
        assert_eq!(c.find("ETH-A1"), DEFAULTS.find("ETH-A1"));
        assert_eq!(c.active, *c.find("ETH-A1").unwrap());
        assert_eq!(c.find("my-copy"), Some(&copy));
        previous["execution_modules"]["allocation"]["pilot"] = json!(30);
        c.managed_profiles = vec![previous.clone()];
        c.options.insert("staged_version".into(), json!(1));
        c.upgrade_presets()?;
        assert_eq!(c.find("ETH-A1"), Some(&previous));
        Ok(())
    }

    #[test]
    fn presets_and_indicators_compile() {
        let catalog = Catalog::default();
        assert_eq!(catalog.factor_profiles.len(), 15);
        assert_eq!(catalog.managed_profiles.len(), 1);
        let defaults = catalog.options["research_defaults"].as_object().unwrap();
        assert_eq!(
            defaults.len(),
            catalog.factor_profiles.len() + catalog.managed_profiles.len()
        );
        for p in catalog
            .factor_profiles
            .iter()
            .chain(&catalog.managed_profiles)
        {
            assert_eq!(defaults[p["id"].as_str().unwrap()]["initial_usdt"], 10.0);
        }
        for id in ["SQ15-ETH", "SQ15-BTC"] {
            assert!(catalog.find(id).is_none());
        }
        super::super::profile::validate(catalog.find("ETH-A1").unwrap()).unwrap();
        assert_eq!(catalog.indicator_catalog.len(), 102);
        Library::compile(&catalog.indicator_catalog).unwrap();
        for p in &catalog.factor_profiles {
            super::super::profile::validate(p).unwrap_or_else(|e| panic!("{} {e:#}", p["id"]));
            let env = json!({"format":"gatequant.profile.v1","profile":p});
            crate::strategy::import_strategy(&serde_json::to_vec(&env).unwrap())
                .unwrap_or_else(|e| panic!("{} {e:#}", p["id"]));
            let defs =
                serde_json::from_value::<Vec<Indicator>>(p["rules"]["indicator_library"].clone())
                    .unwrap();
            Library::compile(&defs).unwrap_or_else(|e| panic!("{} {e:#}", p["id"]));
        }
    }
}
