//! Only use snapshots owned by this workspace. Never substitute the latest
//! catalog entry for a historical profile, including an unsaved draft.
use super::{Access, Api, Failure, Id, Research, Store, metadata, view};
use crate::workbench::{catalog::Catalog, report};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Query, State},
};
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(in crate::api::desk) struct Page {
    pub(super) offset: u32,
    pub(super) q: String,
    pub(super) status: String,
    pub(super) strategy_id: String,
    pub(super) version: String,
}

const SIZE: usize = 8;
fn local_date(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds.saturating_add(28800), 0)
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

impl Page {
    fn matches(&self, id: &str, name: &str, created: i64, meta: &Research, terms: &[&str]) -> bool {
        let hash = report::strategy_fingerprint(&meta.profile).unwrap_or_default();
        if !self.version.is_empty() && hash != self.version {
            return false;
        }
        if terms.is_empty() {
            return true;
        }
        let mut text = format!(
            "{id} {name} {} {} {} {} {} {} {} {} {} #{}",
            meta.profile["id"].as_str().unwrap_or_default(),
            meta.profile["name"].as_str().unwrap_or_default(),
            meta.exchange,
            meta.symbol,
            meta.start,
            meta.end,
            local_date(meta.from),
            local_date(meta.until),
            local_date(created),
            hash
        );
        if let Some(v) = meta.revision {
            text.push_str(&format!(" v{v} "));
        }
        let text = text.to_lowercase();
        terms.iter().all(|t| text.contains(t))
    }
}

/// Filter before paging, including hidden and status predicates. Keep only a
/// single page and one lookahead in memory, even for large historical drafts.
pub(super) async fn page(db: &Store, a: &Access, q: &Page) -> Result<(Vec<Value>, bool)> {
    ensure!(
        q.q.len() <= 512 && q.version.len() <= 64 && q.strategy_id.len() <= 256,
        "请缩短搜索条件"
    );
    let search = q.q.to_lowercase();
    let terms: Vec<_> = search.split_whitespace().collect();
    let filtered = !terms.is_empty() || !q.version.is_empty();
    let mut query=sqlx::QueryBuilder::<sqlx::Sqlite>::new(
        "SELECT j.id,j.name,j.created,d.metadata FROM desk_runs d JOIN jobs j ON j.id=d.job_id AND j.workspace=d.workspace
         WHERE d.hidden=0 AND d.workspace=");
    query.push_bind(&a.workspace);
    match q.status.as_str() {
        "" => {}
        "active" => {
            query.push(" AND j.status IN ('queued','running')");
        }
        "done" | "completed" => {
            query.push(" AND j.status='completed'");
        }
        "cancelled" | "failed" | "queued" | "running" => {
            query.push(" AND j.status=").push_bind(&q.status);
        }
        _ => anyhow::bail!("回测状态无效"),
    }
    if !q.strategy_id.is_empty() {
        query
            .push(" AND json_extract(d.metadata,'$.profile.id')=")
            .push_bind(&q.strategy_id);
    }
    query.push(" ORDER BY j.created DESC,j.rowid DESC");
    if !filtered {
        query.push(" LIMIT 9 OFFSET ").push_bind(q.offset);
    }
    let mut rows = query
        .build_query_as::<(String, String, i64, String)>()
        .fetch(&db.app);
    let mut selected = Vec::with_capacity(SIZE);
    let mut more = false;
    let mut skip = if filtered { q.offset } else { 0 };
    while let Some((id, name, created, metadata)) = rows.try_next().await? {
        let run = report::decode(&metadata)?;
        if filtered && !q.matches(&id, &name, created, &run, &terms) {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if selected.len() == SIZE {
            more = true;
            break;
        }
        selected.push((id, run));
    }
    drop(rows);
    let mut data = Vec::with_capacity(selected.len());
    for (id, run) in selected {
        if let Some(row) = db.job(a, &id).await? {
            data.push(view(row, &run));
        }
    }
    Ok((data, more))
}

pub(in crate::api::desk) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Page>,
) -> Api<Json<Value>> {
    let (rows, more) = page(&db, &a, &q).await?;
    Ok(Json(json!({"research_jobs":rows,"has_more":more})))
}

pub(in crate::api::desk) async fn versions(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Id>,
) -> Api<Json<Value>> {
    let selected = metadata(&db, &a, &q.id).await?;
    let key = selected.profile["id"]
        .as_str()
        .context("快照缺少策略编号")?;
    let mut rows=sqlx::query_as::<_,(String,i64,String,bool)>(
        "SELECT j.id,j.created,d.metadata,EXISTS(SELECT 1 FROM desk_summary_jobs s WHERE s.job_id=j.id)
         FROM desk_runs d JOIN jobs j ON j.id=d.job_id AND j.workspace=d.workspace
         WHERE d.workspace=? AND d.hidden=0 AND j.status='completed' AND json_extract(d.metadata,'$.profile.id')=?
         ORDER BY j.created DESC,j.rowid DESC")
        .bind(&a.workspace).bind(key).fetch(&db.app);
    let mut jobs = vec![];
    while let Some((id, created, raw, summary)) =
        rows.try_next().await.map_err(anyhow::Error::from)?
    {
        let m = report::decode(&raw)?;
        jobs.push(json!({"id":id,"created_at":created,"summary_only":summary,"revision":m.revision,
            "strategy_fingerprint":report::strategy_fingerprint(&m.profile),"name":m.profile["name"],
            "exchange":m.exchange,"symbol":m.symbol,"start":m.start,"end":m.end}));
    }
    Ok(Json(json!({"profile_id":key,"jobs":jobs})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::desk) struct Restore {
    id: String,
    revision: u64,
}

pub(in crate::api::desk) async fn restore(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Restore>,
) -> Api<Json<Value>> {
    if !a.can_write() {
        return Err(Failure(
            axum::http::StatusCode::FORBIDDEN,
            "当前工作区为只读".into(),
        ));
    }
    let run = metadata(&db, &a, &q.id).await?;
    let key = run.profile["id"]
        .as_str()
        .context("快照缺少策略编号")?
        .to_owned();
    let mut catalog = Catalog::load(&db, &a, None).await?;
    if catalog.revision != q.revision {
        return Err(Failure::conflict());
    }
    if catalog.find(&key) == Some(&run.profile) {
        return Ok(Json(
            json!({"id":key,"revision":catalog.revision,"unchanged":true}),
        ));
    }
    catalog.put(run.profile, false)?;
    let catalog = catalog
        .commit(
            &db,
            &a,
            q.revision,
            format!("从回测 {} 恢复策略 {key}", q.id),
        )
        .await?
        .ok_or_else(Failure::conflict)?;
    Ok(Json(
        json!({"id":key,"revision":catalog.revision,"strategy_fingerprint":catalog.find(&key).and_then(report::strategy_fingerprint)}),
    ))
}
