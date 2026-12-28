//! Drafts are mutable with a compare-and-swap revision. Published versions only append.
use super::Store;
use crate::{
    config::{JOB_FORMAT, Job},
    domain::{valid_id, valid_name},
    market::OpenInterest,
    strategy::{Indicator, Library, Model, Plan, Strategy},
    workspace::Access,
};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;

#[derive(Serialize, Deserialize, FromRow, Debug)]
pub struct Entry {
    pub kind: String,
    pub asset: String,
    pub name: String,
    pub revision: i64,
    pub created: i64,
    pub draft: bool,
}

#[derive(Serialize, Deserialize, FromRow, Debug)]
pub struct Document {
    #[sqlx(flatten)]
    pub entry: Entry,
    #[sqlx(json)]
    pub content: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub name: String,
    pub base: i64,
    pub content: Value,
}

// Keep the original document limit. A long OI tape is independently bounded
// and type-checked, including for drafts. Bar data is archived separately.
fn check_size(kind: &str, content: &Value) -> Result<()> {
    const DOCUMENT: usize = 512 * 1024;
    const OI_TAPE: usize = 8 * 1024 * 1024;
    let total = serde_json::to_vec(content)?.len();
    if total <= DOCUMENT {
        return Ok(());
    }
    if kind == "strategy"
        && content["format"] == JOB_FORMAT
        && let Some(rows) = content["data"]["open_interest"].as_array()
    {
        ensure!(total <= DOCUMENT + OI_TAPE, "策略或持仓量快照过大");
        let bytes = serde_json::to_vec(rows)?;
        ensure!(bytes.len() <= OI_TAPE, "持仓量快照上限为 8 MiB");
        ensure!(
            total - bytes.len() + 2 <= DOCUMENT,
            "除持仓量外的策略内容超过 512 KiB，请先将主行情归档"
        );
        let points: Vec<OpenInterest> = serde_json::from_slice(&bytes)?;
        OpenInterest::validate(&points)?;
        return Ok(());
    }
    bail!("资源超过 512 KiB。请先将主行情保存到行情中心，或减少内联的事件与联动数据。")
}

async fn validate(
    store: &Store,
    access: &Access,
    kind: &str,
    id: &str,
    change: &Change,
    draft: bool,
) -> Result<()> {
    ensure!(
        valid_id(id) && valid_name(&change.name) && (0..=1_000_000_000).contains(&change.base),
        "无效名称、版本或资源标识"
    );
    ensure!(
        matches!(kind, "strategy" | "indicators" | "model"),
        "无效资源类型"
    );
    check_size(kind, &change.content)?;
    if draft {
        return Ok(());
    }
    match kind {
        "strategy" if change.content["format"] == JOB_FORMAT => {
            let job: Job = serde_json::from_value(change.content.clone())?;
            ensure!(
                job.strategy.id == id && job.strategy.name == change.name,
                "资源名与策略快照不一致"
            );
            store.inspect_job(access, job).await?;
        }
        "strategy" => {
            let strategy: Strategy = serde_json::from_value(change.content.clone())?;
            ensure!(
                strategy.id == id && strategy.name == change.name,
                "资源名与策略快照不一致"
            );
            Plan::compile(&strategy)?;
        }
        "indicators" => {
            let indicators: Vec<Indicator> = serde_json::from_value(change.content.clone())?;
            ensure!(!indicators.is_empty(), "请至少添加一个指标");
            Library::compile(&indicators)?;
        }
        "model" => {
            let m: Model = serde_json::from_value(change.content.clone())?;
            ensure!(m.id == id, "模型标识与资源不一致");
            m.validate()?;
        }
        _ => bail!("未知资源"),
    }
    Ok(())
}

impl Store {
    pub async fn catalog(&self, access: &Access) -> Result<Vec<Entry>> {
        Ok(sqlx::query_as(
            "SELECT kind,asset,name,revision,created,1 AS draft FROM drafts WHERE workspace=?1
            UNION ALL
            SELECT kind,asset,name,revision,created,0 AS draft FROM versions v
            WHERE workspace=?1 AND revision=(SELECT MAX(revision) FROM versions
             WHERE workspace=v.workspace AND kind=v.kind AND asset=v.asset)
            ORDER BY created DESC,kind,asset",
        )
        .bind(&access.workspace)
        .fetch_all(&self.app)
        .await?)
    }

    pub async fn history(&self, access: &Access, kind: &str, id: &str) -> Result<Vec<Entry>> {
        Ok(sqlx::query_as(
            "SELECT kind,asset,name,revision,created,0 AS draft FROM versions
            WHERE workspace=? AND kind=? AND asset=? ORDER BY revision DESC LIMIT 500",
        )
        .bind(&access.workspace)
        .bind(kind)
        .bind(id)
        .fetch_all(&self.app)
        .await?)
    }

    pub async fn document(
        &self,
        access: &Access,
        kind: &str,
        id: &str,
        draft: bool,
        rev: Option<i64>,
    ) -> Result<Option<Document>> {
        let query = if draft {
            "SELECT kind,asset,name,revision,created,1 AS draft,content FROM drafts
             WHERE workspace=?1 AND kind=?2 AND asset=?3 AND (?4 IS NULL OR revision=?4)"
        } else {
            "SELECT kind,asset,name,revision,created,0 AS draft,content FROM versions
             WHERE workspace=?1 AND kind=?2 AND asset=?3 AND (?4 IS NULL OR revision=?4)
             ORDER BY revision DESC LIMIT 1"
        };
        Ok(sqlx::query_as(query)
            .bind(&access.workspace)
            .bind(kind)
            .bind(id)
            .bind(rev)
            .fetch_optional(&self.app)
            .await?)
    }

    /// Returns None if another editor has already advanced this revision.
    pub async fn save(
        &self,
        access: &Access,
        kind: &str,
        id: &str,
        draft: bool,
        change: &Change,
    ) -> Result<Option<i64>> {
        ensure!(access.can_write(), "工作区只读");
        validate(self, access, kind, id, change, draft).await?;
        let _guard = self.write_guard()?;
        let query = if draft {
            "INSERT INTO drafts(workspace,kind,asset,name,content,revision)
             SELECT ?1,?2,?3,?4,?5,?6+1
             WHERE COALESCE((SELECT revision FROM drafts WHERE workspace=?1 AND kind=?2 AND asset=?3),0)=?6
             ON CONFLICT(workspace,kind,asset) DO UPDATE SET
             name=excluded.name,content=excluded.content,revision=excluded.revision,created=unixepoch()"
        } else {
            "INSERT INTO versions(workspace,kind,asset,name,content,revision)
             SELECT ?1,?2,?3,?4,?5,?6+1 WHERE COALESCE((SELECT MAX(revision) FROM versions
             WHERE workspace=?1 AND kind=?2 AND asset=?3),0)=?6"
        };
        let changed = sqlx::query(query)
            .bind(&access.workspace)
            .bind(kind)
            .bind(id)
            .bind(&change.name)
            .bind(serde_json::to_string(&change.content)?)
            .bind(change.base)
            .execute(&self.app)
            .await?;
        Ok((changed.rows_affected() == 1).then_some(change.base + 1))
    }

    pub async fn discard(
        &self,
        access: &Access,
        kind: &str,
        id: &str,
        revision: i64,
    ) -> Result<bool> {
        ensure!(access.can_write(), "工作区只读");
        let _guard = self.write_guard()?;
        Ok(sqlx::query(
            "DELETE FROM drafts WHERE workspace=? AND kind=? AND asset=? AND revision=?",
        )
        .bind(&access.workspace)
        .bind(kind)
        .bind(id)
        .bind(revision)
        .execute(&self.app)
        .await?
        .rows_affected()
            == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn large_quantity_tapes_have_independent_limits_and_strict_validation() -> Result<()> {
        let pts = (1..=20_000)
            .map(|n| json!({"ts": n * 300, "value": 12000.001}))
            .collect::<Vec<_>>();
        let mut doc = json!({"format":JOB_FORMAT,"data":{"open_interest":pts}});
        assert!(serde_json::to_vec(&doc)?.len() > 512 * 1024);
        check_size("strategy", &doc)?;
        assert!(check_size("indicators", &doc).is_err());
        doc["data"]["open_interest"][1]["ts"] = json!(300);
        assert!(check_size("strategy", &doc).is_err());
        doc["data"]["open_interest"][1]["ts"] = json!(600);
        doc["data"]["open_interest"][1]["payload"] = json!("unrelated");
        assert!(check_size("strategy", &doc).is_err());
        doc["data"]["open_interest"][1]
            .as_object_mut()
            .unwrap()
            .remove("payload");
        doc["name"] = json!("x".repeat(512 * 1024));
        assert!(check_size("strategy", &doc).is_err());
        Ok(())
    }
}
