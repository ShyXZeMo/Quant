use super::{
    Api, Failure,
    market::{now, source},
};
use crate::{
    jobs::JobRow,
    storage::Store,
    workbench::{
        replay::{Request, Research},
        report,
    },
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};

mod history;
pub(super) use history::{list, restore, versions};

#[derive(Deserialize)]
pub(super) struct Id {
    id: String,
}

fn view(row: JobRow, meta: &Research) -> Value {
    let status = match row.status.as_str() {
        "completed" => "done",
        s => s,
    };
    let active = matches!(status, "queued" | "running");
    let phase = row.market.as_ref().and_then(|p| p.phase.as_deref());
    let detail = row
        .market
        .as_ref()
        .and_then(|p| p.preview.as_ref()?.message());
    let progress = if active && let Some(message) = detail {
        message
    } else if active && phase.is_some() {
        match phase {
            Some("waiting") => "等待准备行情".into(),
            Some("checking") => "核对已有行情".into(),
            Some("writing") => "校验行情归档".into(),
            _ => {
                let p = row.market.as_ref().unwrap();
                format!("准备行情 · 已复用 {} 根 · 新增 {} 根", p.reused, p.fetched)
            }
        }
    } else if status == "queued" {
        "等待执行".to_owned()
    } else {
        format!(
            "{} / {} 根 · {:.1}%",
            row.done,
            row.total,
            100. * row.done as f64 / row.total.max(1) as f64
        )
    };
    json!({"id":row.id,"name":row.name,"status":status,"summary_only":row.summary_only,"created_at":row.created,"completed_at":row.finished,
        "started_at":row.started,"completed_bars":row.done,"total_bars":row.total,"market":row.market,"progress":progress,"error":row.error,"cancellable":active,"external":false,
        "exchange":meta.exchange,"start":meta.start,"end":meta.end,"symbol":meta.symbol,"profile":meta.profile,"source":meta.source,
        "profile_id":meta.profile["id"],"revision":meta.revision,"strategy_fingerprint":report::strategy_fingerprint(&meta.profile),
        "public_history":meta.uses_public_history() || meta.binance_daily(),
        "market_sources":meta.market_sources.as_ref().map(|m|m.label()),
        "sample_seconds":meta.sample_seconds,"trade_archive":meta.trade_archive(),"signal_source":meta.signal_source,"data_sources":meta.data_sources,"resolved_sources":meta.source_summary(),"aggregate_exchanges":meta.aggregate_exchanges,"runtime":meta.runtime,"playback":meta.playback,"research_settings":meta.research_settings,"rolling_snapshot":meta.rolling_snapshot,
        "result":row.summary.as_ref().map(report::basic)})
}

pub(super) async fn recent(db: &Store, a: &Access, offset: u32) -> Result<Vec<Value>> {
    Ok(history::page(
        db,
        a,
        &history::Page {
            offset,
            ..Default::default()
        },
    )
    .await?
    .0)
}

async fn metadata(db: &Store, a: &Access, id: &str) -> Api<Research> {
    let metadata: String = sqlx::query_scalar(
        "SELECT metadata FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0",
    )
    .bind(&a.workspace)
    .bind(id)
    .fetch_optional(&db.app)
    .await
    .map_err(anyhow::Error::from)?
    .ok_or_else(Failure::missing)?;
    Ok(report::decode(&metadata)?)
}

async fn load(db: &Store, a: &Access, id: &str) -> Api<Value> {
    let meta = metadata(db, a, id).await?;
    let row = db.job(a, id).await?.ok_or_else(Failure::missing)?;
    let completed = row.status == "completed" && !row.summary_only;
    let mut data = view(row, &meta);
    if data["summary_only"] == true {
        data["result"]["summary_only"] = json!(true);
        data["result"]["notes"] = json!([report::SUMMARY_NOTE]);
    } else if completed {
        let dir = db.report_path(a, id).await?.context("回测报告不可用")?;
        data["result"] = tokio::task::spawn_blocking(move || report::detail(&dir, &meta))
            .await
            .map_err(anyhow::Error::from)??;
        // Never substitute today's public tape for historical fills. Check
        // the exact content address again so reimport restores chart access.
        if db.root.join("COMPACT_RESTORE").is_file()
            && let Some(archive) = data["result"]["archive"].as_str()
        {
            let root = db.archive_root(&a.workspace, Some(archive))?;
            let bundle = db.workspace(&a.workspace).join("signals").join(archive);
            if !root.join(archive).join("bars.parquet").is_file()
                && !crate::backtest::calibrated::bundle_ready(&bundle)
            {
                data["result"]["archive_omitted"] = json!(true);
                if let Some(notes) = data["result"]["notes"].as_array_mut() {
                    notes.push(json!("由精简备份还原。原始报告和成交记录可查阅。逐根回放需重新导入匹配的行情归档。"));
                }
            }
        }
    }
    Ok(data)
}

#[derive(Deserialize)]
pub(super) struct Earlier {
    id: String,
    before: u64,
}

pub(super) async fn evidence(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Earlier>,
) -> Api<Json<Value>> {
    if let Some(key) = q.id.strip_prefix("auto-") {
        return Ok(Json(
            crate::workbench::follow::evidence(&db, &a, key, q.before).await?,
        ));
    }
    metadata(&db, &a, &q.id).await?;
    let dir = db
        .report_path(&a, &q.id)
        .await?
        .ok_or_else(Failure::missing)?;
    Ok(Json(
        tokio::task::spawn_blocking(move || report::earlier(&dir, q.before))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

#[derive(Deserialize)]
pub(super) struct Window {
    id: String,
    start: i64,
    end: i64,
}

/// An overlay on a saved task must use the exact recorded market, rule
/// evaluations and simulated orders. Do not re-run a recently edited profile.
pub(super) async fn markers(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Window>,
) -> Api<Json<Value>> {
    let meta = metadata(&db, &a, &q.id).await?;
    let dir = db
        .report_path(&a, &q.id)
        .await?
        .ok_or_else(Failure::missing)?;
    let result = tokio::task::spawn_blocking(move || report::markers(&dir, &meta, q.start, q.end))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

pub(super) async fn entry_review(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<report::entry_review::Review>,
) -> Api<Json<Value>> {
    let run = metadata(&db, &a, &q.id).await?;
    let dir = db
        .report_path(&a, &q.id)
        .await?
        .ok_or_else(Failure::missing)?;
    let root = db.workspace(&a.workspace).join("inputs");
    let permit = report::entry_review::SLOTS.try_acquire().map_err(|_| {
        Failure(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "正在复核其他报告，请稍后重试".into(),
        )
    })?;
    let result = tokio::task::spawn_blocking(move || {
        let _slot = permit;
        report::entry_review::calculate(&dir, &root, &run, q)
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

pub(super) async fn timeline(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<crate::jobs::preview::Query>,
) -> Api<Json<Value>> {
    Ok(Json(crate::jobs::preview::read(&db, &a, q).await?))
}

pub(super) async fn status(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Id>,
) -> Api<Json<Value>> {
    let meta = metadata(&db, &a, &q.id).await?;
    let row = db.job(&a, &q.id).await?.ok_or_else(Failure::missing)?;
    let mut data = view(row, &meta);
    data.as_object_mut().unwrap().remove("profile");
    Ok(Json(data))
}
pub(super) async fn read(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Id>,
) -> Api<Json<Value>> {
    if q.id.starts_with("direct-") {
        return Ok(Json(
            crate::workbench::direct::detail(&db, &a, &q.id)
                .await?
                .ok_or_else(Failure::missing)?,
        ));
    }
    Ok(Json(load(&db, &a, &q.id).await?))
}
// Resolve calendar and instrument availability only. No tape is
// downloaded and no trading or backtest task can start on this route.
pub(super) async fn range(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(mut input): Json<Request>,
) -> Api<Json<Value>> {
    if input.require_daily {
        return Err(anyhow::anyhow!("币安日档回测需要明确的起止时间").into());
    }
    let tape = source(&db, &a, &h)?;
    input.all_history = true;
    let run = Research::resolve(&db, &a, &tape, input, now()).await?;
    Ok(Json(
        json!({"start":run.start,"end":run.end,"source":run.source,"exchange":run.exchange,"symbol":run.symbol,"sample_seconds":run.sample_seconds,"trade_archive":run.trade_archive(),"signal_source":run.signal_source,"data_sources":run.data_sources,"resolved_sources":run.source_summary(),"aggregate_exchanges":run.aggregate_exchanges,"runtime":run.runtime,"playback":run.playback}),
    ))
}

pub(super) async fn submit(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    h: HeaderMap,
    Json(input): Json<Request>,
) -> Api<Json<Value>> {
    let tape = source(&db, &a, &h)?;
    let lookup = input.lookup_only;
    let daily = input.require_daily;
    if daily && (input.all_history || input.rolling_snapshot || input.strategy_id.is_none()) {
        return Err(anyhow::anyhow!("币安日档回测需要已保存的策略和固定起止时间").into());
    }
    let reuse = input.prefer_existing || input.prefer_recent || lookup || input.rolling_snapshot;
    let at = now();
    let mut data = Research::resolve(&db, &a, &tape, input, at).await?;
    data.select_daily_history(at)?;
    if daily && !data.binance_daily() {
        return Err(anyhow::anyhow!(
            "当前策略或区间不适用币安历史日档。请选择 BTC 或 ETH 的收盘策略、1 或 5 分钟采样及已结束的 UTC 日。"
        ).into());
    }
    if reuse && let Some(id) = data.matching(&db, &a).await? {
        let mut report = load(&db, &a, &id).await?;
        report["reused_report"] = json!(report["status"] == "done");
        return Ok(Json(report));
    }
    if lookup {
        return Ok(Json(json!({"status":"no_report"})));
    }
    if !a.can_write() {
        return Err(Failure(
            axum::http::StatusCode::FORBIDDEN,
            "当前工作区为只读".into(),
        ));
    }
    let id = db.reserve_research(&a, &data, reuse).await?;
    Ok(Json(load(&db, &a, &id).await?))
}
/// Use the server-side request saved with this report. A newly selected
/// strategy revision, chart or account must not change a historical rerun.
pub(super) async fn rerun(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Id>,
) -> Api<Json<Value>> {
    if !a.can_write() {
        return Err(Failure(
            axum::http::StatusCode::FORBIDDEN,
            "当前工作区为只读".into(),
        ));
    }
    let run = metadata(&db, &a, &q.id).await?;
    let row = db.job(&a, &q.id).await?.ok_or_else(Failure::missing)?;
    if row.status != "completed" {
        return Err(anyhow::anyhow!("请选择已完成的回测或历史汇总").into());
    }
    crate::workbench::feeds::Plan::pinned(&db, &run, false).await?;
    let id = db.reserve_research(&a, &run, false).await?;
    Ok(Json(load(&db, &a, &id).await?))
}

pub(super) async fn cancel(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Id>,
) -> Api<Json<Value>> {
    let row = load(&db, &a, &q.id).await?;
    if row["cancellable"] == true {
        db.cancel(&a, &q.id).await?;
    }
    if q.id.starts_with("direct-") {
        return Ok(Json(
            crate::workbench::direct::detail(&db, &a, &q.id)
                .await?
                .ok_or_else(Failure::missing)?,
        ));
    }
    Ok(Json(load(&db, &a, &q.id).await?))
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Delete {
    One { id: String },
    Many { ids: Vec<String> },
}
pub(super) async fn remove(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(q): Json<Delete>,
) -> Api<Json<Value>> {
    if !a.can_write() {
        return Err(Failure(
            axum::http::StatusCode::FORBIDDEN,
            "当前工作区为只读".into(),
        ));
    }
    let (ids, single) = match q {
        Delete::One { id } => (vec![id], true),
        Delete::Many { ids } => (ids, false),
    };
    if !(1..=100).contains(&ids.len())
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err(anyhow::anyhow!("请勾选 1 至 100 份不同的回测记录").into());
    }
    let _guard = db.write_guard()?;
    let mut tx = db
        .app
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(anyhow::Error::from)?;
    for id in &ids {
        let status: String=sqlx::query_scalar(
        "SELECT j.status FROM desk_runs d JOIN jobs j ON j.workspace=d.workspace AND j.id=d.job_id
         WHERE d.workspace=? AND d.job_id=? AND d.hidden=0")
        .bind(&a.workspace).bind(id).fetch_optional(&mut *tx).await.map_err(anyhow::Error::from)?
        .ok_or_else(Failure::missing)?;
        check_finished(!matches!(status.as_str(), "running" | "queued"))?;
        let following: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM desk_follows WHERE seed=? AND workspace=? AND enabled=1)",
        )
        .bind(id)
        .bind(&a.workspace)
        .fetch_one(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
        if following {
            return Err(anyhow::anyhow!("请先暂停对应的自动回测").into());
        }
        let result =
        sqlx::query("UPDATE desk_runs SET hidden=1 WHERE workspace=? AND job_id=? AND hidden=0 AND NOT EXISTS(SELECT 1 FROM desk_tasks p WHERE p.workspace=desk_runs.workspace AND p.job_id=desk_runs.job_id AND p.state IN ('starting','running','reconcile'))")
            .bind(&a.workspace)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(anyhow::Error::from)?;
        if result.rows_affected() != 1 {
            return Err(anyhow::anyhow!("该回测仍有关联的交易任务，请先处理任务").into());
        }
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(if single {
        json!({"deleted":ids[0]})
    } else {
        json!({"deleted":ids})
    }))
}
fn check_finished(finished: bool) -> Result<()> {
    ensure!(finished, "请先停止正在运行的回测");
    Ok(())
}
