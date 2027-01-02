use super::{Api, Failure};
use crate::{
    storage::Store,
    workbench::{
        accounts,
        assignments::{self, Batch, Prepare, Prepared, Start, Stop},
        catalog::Catalog,
        connected,
        consent::Review,
        direct,
        paper::{self, Task},
    },
    workspace::Access,
};
use anyhow::Result;
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) async fn preview(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<direct::Direct>,
) -> Api<Json<Value>> {
    Ok(Json(input.preview(&db, &a).await?))
}

pub(super) async fn prepare(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Prepare>,
) -> Api<Json<Vec<Prepared>>> {
    Ok(Json(assignments::prepare(&db, &a, input).await?))
}
fn owner_session<'a>(headers: &'a HeaderMap, user: &crate::accounts::Principal) -> Result<&'a str> {
    super::accounts::secure(headers)?;
    anyhow::ensure!(
        user.access.can_write() && user.home == user.access.workspace,
        "仅账户所有者可确认实盘"
    );
    super::super::guard::cookie(headers, "qx_session").ok_or_else(|| anyhow::anyhow!("请重新登录"))
}
pub(super) async fn review(
    State(db): State<Store>,
    Extension(user): Extension<crate::accounts::Principal>,
    headers: HeaderMap,
    Json(input): Json<Batch>,
) -> Api<Json<Value>> {
    let session = owner_session(&headers, &user)?;
    if input.review_id.is_some()
        || input.confirm_position_changes
        || !input.confirm_settings.is_empty()
    {
        return Err(anyhow::anyhow!("请重新核对启动参数").into());
    }
    if input.inspect_settings {
        let review = Review::inspect(&db, &user.access, session, &input.targets).await?;
        return Ok(Json(
            serde_json::to_value(review).map_err(anyhow::Error::from)?,
        ));
    }
    let id = Review::issue(&db, &user.access, session, &input.targets).await?;
    Ok(Json(json!({"review_id":id})))
}
pub(super) async fn batch(
    State(db): State<Store>,
    Extension(user): Extension<crate::accounts::Principal>,
    headers: HeaderMap,
    Json(input): Json<Batch>,
) -> Api<Json<Vec<Task>>> {
    let a = &user.access;
    let switching = input.targets.iter().any(|t| t.position_change.is_some());
    if switching != input.confirm_position_changes || (switching && input.review_id.is_none()) {
        return Err(anyhow::anyhow!("请核对并确认本次账户持仓模式变更").into());
    }
    if input.inspect_settings || (!input.confirm_settings.is_empty() && input.review_id.is_none()) {
        return Err(anyhow::anyhow!("请重新核对交易所设置").into());
    }
    let review = if let Some(id) = input.review_id {
        let session = owner_session(&headers, &user)?;
        Some(
            Review::from_request(session, &id, a, &input.targets)?
                .with_settings(input.confirm_settings)?,
        )
    } else {
        if input.targets.iter().any(|t| t.confirmation.is_some()) {
            super::accounts::secure(&headers)?;
        }
        None
    };
    Ok(Json(
        assignments::launch_reviewed(&db, a, input.targets, review).await?,
    ))
}
pub(super) async fn start(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    headers: HeaderMap,
    Json(q): Json<Start>,
) -> Api<Json<Task>> {
    if q.confirmation.is_some() {
        super::accounts::secure(&headers)?;
    }
    Ok(Json(assignments::launch(&db, &a, vec![q]).await?.remove(0)))
}
pub(super) async fn reconcile(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    headers: HeaderMap,
    Json(input): Json<connected::Review>,
) -> Api<Json<Task>> {
    super::accounts::secure(&headers)?;
    Ok(Json(connected::reconcile(&db, &a, input).await?))
}
pub(super) async fn remove(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<assignments::Remove>,
) -> Api<Json<Value>> {
    assignments::remove(&db, &a, q).await?;
    Ok(Json(json!({"removed":true})))
}
pub(super) async fn stop(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Stop>,
) -> Api<Json<Task>> {
    Ok(Json(assignments::stop(&db, &a, q).await?))
}

#[derive(Deserialize)]
pub(super) struct Selection {
    task_id: Option<String>,
    job_id: Option<String>,
    before: Option<i64>,
}
async fn reports(db: &Store, a: &Access, selected: Option<&str>) -> Result<Vec<Value>> {
    let records = sqlx::query_as::<_, (String, String)>(
        "SELECT d.job_id, d.metadata FROM desk_runs d
         JOIN jobs j ON j.workspace=d.workspace AND d.job_id=j.id
         WHERE j.status='completed' AND d.workspace=? AND d.hidden=0
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id) ORDER BY
         (d.job_id=?) DESC,
         EXISTS(SELECT 1 FROM desk_tasks p WHERE p.job_id=d.job_id AND p.workspace=d.workspace
                AND p.state IN ('starting','running','reconcile')) DESC,
         j.created DESC, j.rowid DESC LIMIT 150",
    )
    .bind(&a.workspace)
    .bind(selected)
    .fetch_all(&db.app)
    .await?;
    let library = Catalog::load(db, a, None).await?;
    let mut options = vec![];
    for (id, metadata) in records {
        let run = crate::workbench::report::decode(&metadata)?;
        // Inspect archived playbacks in research. They contain a fixed event
        // tape, not a reusable live market. The saved profile can still start
        // directly with its own independently chosen execution settings.
        if run.frozen_events() {
            continue;
        }
        // Changing another profile also increments the library revision.
        // Compare the actual rule snapshot, including unsaved research drafts.
        let current =
            run.profile["id"].as_str().and_then(|id| library.find(id)) == Some(&run.profile);
        options.push(json!({"id":id,"name":run.profile["name"],"profile_id":run.profile["id"],"exchange":run.exchange,
            "data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,
            "symbol":run.symbol,"start":run.start,"end":run.end,"source":run.source,"sample_seconds":run.sample_seconds,"runtime":run.runtime,"playback":run.playback,
            "research_settings":run.research_settings,"revision":run.revision,"strategy_fingerprint":crate::workbench::report::strategy_fingerprint(&run.profile),"matches_current":current}));
    }
    Ok(options)
}

pub(super) async fn list(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Selection>,
) -> Api<Json<Value>> {
    let entries = paper::listing(&db, &a).await?;
    let tasks: Vec<_> = entries.iter().map(|entry| &entry.task).collect();
    let task = match &q.task_id {
        Some(id) => Some(
            tasks
                .iter()
                .find(|t| &t.id == id && q.job_id.as_ref().is_none_or(|j| *j == t.job_id))
                .ok_or_else(Failure::missing)?,
        ),
        None => tasks.iter().find(|t| Some(&t.job_id) == q.job_id.as_ref()),
    };
    let activity = if let Some(task) = task {
        db.desk_activity(&a, &format!("desk-{}", task.id), q.before)
            .await?
    } else {
        None
    };
    if q.before.is_some() {
        return Ok(Json(json!({"activity":activity})));
    }
    let options = reports(
        &db,
        &a,
        task.map(|t| t.job_id.as_str()).or(q.job_id.as_deref()),
    )
    .await?;
    let mut seen = std::collections::HashSet::new();
    let direct_runs: Vec<_> = entries
        .iter()
        .filter(|entry| entry.task.direct && seen.insert(&entry.task.job_id))
        .filter_map(|entry| entry.summary.as_ref())
        .collect();
    let accounts = accounts::list(&db, &a).await?;
    let runner = crate::workbench::supervisor::status(&db).await?;
    let details: Vec<_> = entries
        .iter()
        .map(|entry| {
            let t = &entry.task;
            let mut v = json!(t);
            v["strategy_id"] = json!(entry.strategy_id);
            v["unresolved_order"] = json!(entry.unresolved_order);
            if let Some(history) = &entry.recovery {
                v["recovery"] = json!(history);
            }
            if let Some(reason) = t.diagnostic() {
                v["diagnostic"] = json!(reason);
            }
            v
        })
        .collect();
    Ok(Json(
        json!({"tasks":details,"accounts":accounts,"selected_task":task.map(|t|&t.id),
        "activity":activity,"reports":options,"direct_runs":direct_runs,"disabled":db.root.join("TRADING_DISABLED").exists(),"live_enabled":runner.live && a.can_write(),"live_access":runner.live_access(a.can_write()),"owner_confirmation":runner.owner_confirmation && a.can_write(),"runner_online":runner.online}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    strategy_id: String,
    task_id: Option<String>,
    before: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct HistoricalTask {
    id: String,
    account_id: String,
    symbol: String,
    remote: bool,
    touched: i64,
    profile: sqlx::types::Json<Value>,
    revision: Option<i64>,
}

/// Removed task cards and hidden research reports do not erase the actual
/// account ledger. Never re-select a launch target to read historical fills.
pub(super) async fn history(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<History>,
) -> Api<Json<Value>> {
    use crate::workbench::report::strategy_fingerprint;
    use futures_util::TryStreamExt;
    if !crate::domain::valid_id(&q.strategy_id) || (q.task_id.is_none() && q.before.is_some()) {
        return Err(Failure::missing());
    }
    let mut records = sqlx::query_as::<_, HistoricalTask>(
        "SELECT t.id, t.account_id,t.symbol,t.remote,t.touched,
         json_extract(coalesce(d.metadata,r.metadata),'$.profile') AS profile,
         json_extract(coalesce(d.metadata,r.metadata),'$.revision') AS revision
         FROM desk_tasks t
         LEFT JOIN desk_direct d ON t.direct_id=d.id AND d.workspace=t.workspace
         LEFT JOIN desk_runs r ON t.job_id=r.job_id AND r.workspace=t.workspace
         WHERE t.workspace=? AND (? IS NULL OR t.id=?)
           AND json_extract(coalesce(d.metadata,r.metadata),'$.profile.id')=?
         ORDER BY t.touched DESC,t.rowid DESC",
    )
    .bind(&a.workspace)
    .bind(&q.task_id)
    .bind(&q.task_id)
    .bind(&q.strategy_id)
    .fetch(&db.app);
    if let Some(id) = &q.task_id {
        let record = records
            .try_next()
            .await
            .map_err(anyhow::Error::from)?
            .ok_or_else(Failure::missing)?;
        drop(records);
        let activity = db
            .desk_activity(&a, &format!("desk-{id}"), q.before)
            .await?;
        return Ok(Json(
            json!({"task_id":id,"strategy_fingerprint":strategy_fingerprint(&record.profile.0),"activity":activity}),
        ));
    }
    let mut items = Vec::new();
    while let Some(r) = records.try_next().await.map_err(anyhow::Error::from)? {
        items.push(json!({
            "id":r.id,"account_id":r.account_id,"symbol":r.symbol,"remote":r.remote,"touched":r.touched,
            "strategy_fingerprint":strategy_fingerprint(&r.profile.0),"revision":r.revision,"name":r.profile["name"]
        }));
    }
    Ok(Json(json!({"strategy_id":q.strategy_id,"tasks":items})))
}

/// Wake only a viewer of this workspace's selected task. The browser must
/// reread the authorized ledger after a commit. No account data in SSE.
pub(super) async fn funding(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Selection>,
) -> Api<axum::response::Response> {
    funding_stream(&db, a, q, crate::trading::funding_updates()).await
}
async fn funding_stream(
    db: &Store,
    a: Access,
    q: Selection,
    rx: tokio::sync::broadcast::Receiver<(String, String)>,
) -> Api<axum::response::Response> {
    use axum::response::{
        IntoResponse, Sse,
        sse::{Event, KeepAlive},
    };
    use futures_util::{StreamExt, stream};
    use std::time::Duration;
    use tokio::sync::broadcast::error::RecvError;
    let id = q.task_id.ok_or_else(Failure::missing)?;
    if !paper::listing(db, &a)
        .await?
        .iter()
        .any(|t| t.task.id == id)
    {
        return Err(Failure::missing());
    }
    let account = format!("desk-{id}");
    let events = stream::unfold(
        (rx, account, a.workspace),
        |(mut rx, account, workspace)| async move {
            loop {
                match rx.recv().await {
                    Err(RecvError::Closed) => return None,
                    Ok((w, k)) if w != workspace || k != account => continue,
                    Err(RecvError::Lagged(_)) => return None,
                    Ok(_) => break,
                }
            }
            let event = Event::default().data("refresh");
            Some((
                Ok::<_, std::convert::Infallible>(event),
                (rx, account, workspace),
            ))
        },
    );
    let stop = async {
        tokio::select! {
            _=tokio::time::sleep(Duration::from_secs(300))=>(),
            _=tokio::signal::ctrl_c()=>(),
        }
    };
    let mut response = Sse::new(events.take_until(stop))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response();
    response.headers_mut().insert(
        "x-accel-buffering",
        axum::http::HeaderValue::from_static("no"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use tokio::time::{Duration, timeout};
    #[tokio::test]
    async fn funding_alert_is_scoped_to_one_workspace_and_task_with_no_private_data() -> Result<()>
    {
        let root = tempfile::tempdir()?;
        let db = Store::open(root.path()).await?;
        sqlx::raw_sql("INSERT INTO workspaces(id) VALUES('alice'),('bob');
            INSERT INTO desk_accounts(id,workspace,environment,exchange,label) VALUES
            ('one','alice','paper','gate','alice-one'),('two','alice','paper','gate','alice-two'),('three','bob','paper','gate','bob-three');
            INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES
            ('s1','alice','one',1,'{}','{}'),('s2','alice','two',1,'{}','{}'),('s3','bob','three',1,'{}','{}');
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,generation,state,follow,remote) VALUES
            ('t1','s1','alice','one','ETH_USDT',1,'running',1,0),
            ('t2','s2','alice','two','ETH_USDT',1,'running',1,0),
            ('t3','s3','bob','three','ETH_USDT',1,'running',1,0);
        ").execute(&db.app).await?;
        let access = |s: &str| Access {
            workspace: s.into(),
            role: "editor".into(),
        };
        let select = |s: &str| Selection {
            task_id: Some(s.into()),
            job_id: None,
            before: None,
        };
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        assert!(
            funding_stream(&db, access("bob"), select("t1"), tx.subscribe())
                .await
                .is_err()
        );
        let Ok(res) = funding_stream(&db, access("alice"), select("t1"), rx).await else {
            anyhow::bail!("missing subscription")
        };
        assert_eq!(res.headers()["x-accel-buffering"], "no");
        let mut body = res.into_body().into_data_stream();
        for (who, task) in [("bob", "desk-t3"), ("bob", "desk-t1"), ("alice", "desk-t2")] {
            tx.send((who.into(), task.into()))?;
        }
        assert!(
            timeout(Duration::from_millis(35), body.next())
                .await
                .is_err()
        );
        tx.send(("alice".into(), "desk-t1".into()))?;
        let bytes = timeout(Duration::from_secs(1), body.next())
            .await?
            .unwrap()?;
        assert_eq!(std::str::from_utf8(&bytes)?.trim(), "data: refresh");
        drop(body);
        assert_eq!(tx.receiver_count(), 0);
        Ok(())
    }
}
