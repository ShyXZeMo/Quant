use super::{
    PUBLISH_DELAY,
    journal::{self, Journal},
};
use crate::{
    backtest::Summary,
    jobs::Reservation,
    storage::Store,
    workbench::{
        replay::{Research, input_stamp},
        report::{self, Projection},
    },
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::FromRow;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

#[derive(FromRow)]
struct Row {
    seed: String,
    metadata: String,
    name: String,
    enabled: bool,
    updated: i64,
    cursor: i64,
    next_at: i64,
    failures: i64,
    error: Option<String>,
    added: i64,
    last_count: i64,
    busy: bool,
    status: String,
    summary_only: bool,
    phase: Option<String>,
    reused: Option<i64>,
    fetched: Option<i64>,
    state: Option<Vec<u8>>,
    state_hash: Option<String>,
    #[sqlx(json(nullable))]
    summary: Option<Summary>,
}

impl Row {
    fn describe(&self, run: &Research) -> Value {
        let ready = self.status == "completed" && !self.summary_only;
        let phase = match self.status.as_str() {
            "failed" | "cancelled" => self.status.as_str(),
            _ if !self.enabled => "paused",
            "queued" => "queued",
            "running" => self.phase.as_deref().unwrap_or("running"),
            _ if self.error.is_some() => "retry",
            _ if self.busy => "updating",
            _ => "following",
        };
        json!({"id":self.seed,"name":self.name,"profile_id":run.profile["id"],
            "data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,
            "enabled":self.enabled,"updated":self.updated,"start":run.start,
            "cursor":ready.then_some(self.cursor),"initial_end":run.end,"phase":phase,
            "next_at":self.next_at.max(self.cursor+i64::from(run.sample_seconds)+PUBLISH_DELAY),
            "sample_seconds":run.sample_seconds,"runtime":run.runtime,"playback":run.playback,"exchange":run.exchange,"symbol":run.symbol,
            "source":run.source,"added":self.added,"last_count":self.last_count,"error":self.error,
            "failures":self.failures,"ready":ready,"summary_only":self.summary_only,"reused":self.reused,"fetched":self.fetched,
            "return_pct":self.summary.as_ref().map(|s|s.return_pct),
            "trades":self.summary.as_ref().map(|s|s.closed_trades)})
    }
}

async fn rows(db: &Store, a: &Access, id: Option<&str>, head: bool) -> Result<Vec<Row>> {
    Ok(sqlx::query_as(
        "SELECT f.seed,d.metadata,j.name,f.enabled,f.updated,f.cursor,f.next_at,
        f.failures,coalesce(f.error,j.error) AS error,f.added,f.last_count,
        coalesce(f.lease_until,0)>unixepoch() AS busy,j.status,m.phase,m.reused,m.fetched,
        EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id) AS summary_only,
        CASE WHEN ?3 THEN f.state END AS state,f.state_hash,coalesce(f.summary,j.summary) AS summary
        FROM desk_follows f JOIN desk_runs d ON f.seed=d.job_id AND f.workspace=d.workspace
        JOIN jobs j ON f.seed=j.id AND f.workspace=j.workspace
        LEFT JOIN desk_market_jobs m ON m.job_id=j.id
        WHERE f.workspace=?1 AND d.hidden=0 AND (?2 IS NULL OR f.seed=?2)
        ORDER BY f.enabled DESC,f.created DESC,f.seed",
    )
    .bind(&a.workspace)
    .bind(id)
    .bind(head)
    .fetch_all(&db.app)
    .await?)
}

async fn get(db: &Store, a: &Access, id: &str, head: bool) -> Result<Row> {
    rows(db, a, Some(id), head)
        .await?
        .pop()
        .context("找不到该自动回测")
}

pub(crate) async fn list(db: &Store, a: &Access) -> Result<Vec<Value>> {
    rows(db, a, None, false)
        .await?
        .into_iter()
        .map(|r| Ok(r.describe(&report::decode(&r.metadata)?)))
        .collect()
}

pub(crate) async fn fetch(db: &Store, a: &Access, id: &str) -> Result<Value> {
    let r = get(db, a, id, false).await?;
    Ok(r.describe(&report::decode(&r.metadata)?))
}

pub(crate) async fn control(db: &Store, a: &Access, id: &str, enabled: bool) -> Result<Value> {
    ensure!(a.can_write(), "工作区只读");
    if enabled {
        let r = get(db, a, id, false).await?;
        let run = report::decode(&r.metadata)?;
        if r.summary_only || matches!(r.status.as_str(), "failed" | "cancelled") {
            let new_id = db.reserve_run(a, &run, true, Reservation::Follow).await?;
            return fetch(db, a, &new_id).await;
        }
    }
    {
        let _guard = db.write_guard()?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        if enabled {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM desk_follows WHERE workspace=? AND enabled=1 AND seed<>?",
            )
            .bind(&a.workspace)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            ensure!(count < 32, "每个工作区最多同时开启 32 个自动回测");
        }
        let result=sqlx::query("UPDATE desk_follows SET enabled=?1,updated=unixepoch(),lease=NULL,
            lease_until=NULL,failures=0,error=NULL,next_at=0 WHERE workspace=?2 AND seed=?3
            AND EXISTS(SELECT 1 FROM desk_runs d WHERE d.workspace=?2 AND d.job_id=?3 AND d.hidden=0)")
            .bind(enabled).bind(&a.workspace).bind(id).execute(&mut *tx).await?;
        ensure!(result.rows_affected() == 1, "找不到该自动回测");
        tx.commit().await?;
    }
    fetch(db, a, id).await
}

fn at_close(mut run: Research, cursor: i64) -> Result<Research> {
    run.until = cursor;
    run.end = input_stamp(cursor)?;
    if let Some(p) = &mut run.playback {
        p.total_windows =
            ((cursor - run.from) / i64::from(p.coverage_seconds.max(1))).max(0) as u64;
    }
    run.rolling_snapshot = false;
    Ok(run)
}

pub(crate) async fn save(db: &Store, a: &Access, id: &str) -> Result<String> {
    ensure!(a.can_write(), "工作区只读");
    let r = get(db, a, id, true).await?;
    ensure!(!r.summary_only, "{}", report::SUMMARY_NOTE);
    ensure!(r.status == "completed", "首份回测完成后才可保存");
    if r.added == 0 {
        return Ok(r.seed);
    }
    let run = at_close(report::decode(&r.metadata)?, r.cursor)?;
    // Pin the state from the same read as the cursor. A new close may arrive
    // before the queue takes its lock without moving the requested endpoint.
    let pin = Reservation::Export {
        seed: id,
        state: r.state.as_deref().context("缺少自动回测状态")?,
        digest: r.state_hash.as_deref().context("缺少状态摘要")?,
    };
    db.reserve_run(a, &run, true, pin).await
}

type Views = VecDeque<(PathBuf, Projection)>;
static VIEWS: LazyLock<Mutex<Views>> = LazyLock::new(Default::default);

pub(crate) async fn detail(db: &Store, a: &Access, id: &str) -> Result<Value> {
    let mut r = get(db, a, id, true).await?;
    let base = report::decode(&r.metadata)?;
    let follow = r.describe(&base);
    if r.summary_only || r.status != "completed" {
        return Ok(json!({"follow":follow}));
    }
    let dir = db.report_path(a, id).await?.context("回测报告不可用")?;
    let summary = r.summary.take().context("缺少回测结果")?;
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        let view=projection(&db,&dir,&r,&base)?;
        let run=at_close(base,r.cursor)?;
        let mut result=view.render(&run,&summary)?;
        // The growing report has no fixed archive or immutable tape identity.
        result["archive"]=Value::Null;
        if let Some(fields)=result.as_object_mut(){
            fields.remove("tape_sha256");
        }
        {
            let mut views=VIEWS.lock().unwrap();
            if !views.iter().any(|(key,v)|key==&dir&&v.cursor>view.cursor) {
                views.retain(|(key,_)|key!=&dir);
                views.push_front((dir,view));
                views.truncate(3);
            }
        }
        let job=json!({
            "id":format!("auto-{}-{}",r.seed,r.cursor),"status":"done","name":r.name,
            "rolling_snapshot":true,"follow_id":r.seed,"symbol":run.symbol,"source":run.source,"exchange":run.exchange,
            "data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,
            "public_history":run.uses_public_history(),
            "start":run.start,"end":run.end,"sample_seconds":run.sample_seconds,"runtime":run.runtime,"playback":run.playback,"profile":run.profile,
            "research_settings":run.research_settings,"completed_at":r.updated,"result":result
        });
        Ok(json!({"follow":follow,"job":job}))
    }).await?
}

// Never hold a shared lock during disk or SQL access. Each cached projection
// is scoped to one report path, including its data root and workspace.
fn projection(db: &Store, dir: &std::path::Path, r: &Row, base: &Research) -> Result<Projection> {
    let cached = {
        let mut views = VIEWS.lock().unwrap();
        views
            .iter()
            .position(|(key, v)| key == dir && v.cursor <= r.cursor)
            .and_then(|i| views.remove(i))
            .map(|(_, v)| v)
    };
    let mut view = match cached {
        Some(v) => v,
        None => Projection::open(dir)?.0,
    };
    if r.cursor > view.cursor {
        let head = journal::load(
            r.state.as_deref().context("缺少自动回测状态")?,
            r.state_hash.as_deref().context("缺少状态摘要")?,
            &r.seed,
            r.cursor,
            base.sample_seconds,
        )?;
        for batch in Journal::new(
            db,
            &r.seed,
            view.cursor,
            r.cursor,
            view.chain.clone(),
            head.chain.clone(),
        ) {
            view.append(batch?)?;
        }
        view.chain = head.chain;
    }
    Ok(view)
}
