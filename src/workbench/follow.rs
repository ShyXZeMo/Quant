//! Durable, account-independent schedules. The normal research queue owns the
//! first fixed report. Thereafter the worker reads only (cursor, next close].
pub(crate) mod export;
mod journal;
mod view;

use super::{
    cross,
    history::cache,
    replay::{Research, check_range},
    tape::Source,
};
use crate::{
    backtest::{
        Summary,
        follow::{Head, Part, chain},
    },
    storage::Store,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use sqlx::FromRow;
use std::time::Duration;
use tokio::{task::spawn_blocking, time};
use uuid::Uuid;

pub(crate) use journal::evidence;
pub(crate) use view::{control, detail, fetch, list, save};
pub(crate) const PUBLISH_DELAY: i64 = 5;
const MAX_BARS: i64 = 2048;

#[derive(FromRow)]
struct Lease {
    seed: String,
    workspace: String,
    cursor: i64,
    step: u32,
    lease: String,
    state: Option<Vec<u8>>,
    state_hash: Option<String>,
    failures: i64,
}
impl Lease {
    fn access(&self) -> Access {
        Access {
            workspace: self.workspace.clone(),
            role: "editor".into(),
        }
    }
}

async fn claim(db: &Store, now: i64) -> Result<Option<Lease>> {
    // Do not take a write lock every second in an idle workspace. Two
    // processes can read the same candidate, but only one obtains its lease.
    let due: Option<(String,i64)> = sqlx::query_as(
        "SELECT f.seed,f.cursor FROM desk_follows f JOIN jobs j ON j.id=f.seed AND j.workspace=f.workspace
         WHERE f.enabled=1 AND f.next_at<=?1 AND f.cursor+f.step<=?2
         AND coalesce(f.lease_until,0)<=unixepoch() AND j.status='completed'
         ORDER BY f.updated,f.next_at,f.seed LIMIT 1",
    ).bind(now).bind(now - PUBLISH_DELAY).fetch_optional(&db.app).await?;
    let Some((seed, cursor)) = due else {
        return Ok(None);
    };
    let _guard = db.write_guard()?;
    Ok(sqlx::query_as(
        "UPDATE desk_follows SET lease=?,lease_until=unixepoch()+30 WHERE seed=? AND cursor=?
         AND enabled=1 AND next_at<=? AND coalesce(lease_until,0)<=unixepoch()
         RETURNING seed,workspace,cursor,step,lease,state,state_hash,failures",
    )
    .bind(Uuid::new_v4().simple().to_string())
    .bind(seed)
    .bind(cursor)
    .bind(now)
    .fetch_optional(&db.app)
    .await?)
}

async fn renew(db: &Store, lease: &Lease) -> Result<bool> {
    let _guard = db.write_guard()?;
    Ok(sqlx::query(
        "UPDATE desk_follows SET lease_until=unixepoch()+30 WHERE seed=? AND lease=?
             AND enabled=1 AND cursor=? AND lease_until>unixepoch()",
    )
    .bind(&lease.seed)
    .bind(&lease.lease)
    .bind(lease.cursor)
    .execute(&db.app)
    .await?
    .rows_affected()
        == 1)
}

async fn read_head(db: &Store, lease: &Lease, state: Option<Vec<u8>>) -> Result<Head> {
    let (seed, at, step) = (lease.seed.clone(), lease.cursor, lease.step);
    if let Some(bytes) = state {
        let digest = lease.state_hash.clone().context("自动回测缺少状态摘要")?;
        return spawn_blocking(move || journal::load(&bytes, &digest, &seed, at, step)).await?;
    }
    let a = lease.access();
    let mut job = db.job_snapshot(&a, &seed).await?;
    let root = db.archive_root(&a.workspace, job.data.archive.as_deref())?;
    let dir = db
        .report_path(&a, &seed)
        .await?
        .context("自动回测的首份报告不存在")?;
    spawn_blocking(move || {
        job.load_signals(&root)?;
        let head = Head::open(&seed, job, &dir)?;
        head.validate(&seed, at, step)?;
        Ok(head)
    })
    .await?
}

async fn read_part(db: &Store, lease: &Lease, head: &mut Head, end: i64) -> Result<Part> {
    let a = lease.access();
    let (key, metadata): (String, String) = sqlx::query_as(
        "SELECT source,metadata FROM desk_runs WHERE job_id=? AND workspace=? AND hidden=0",
    )
    .bind(&lease.seed)
    .bind(&a.workspace)
    .fetch_one(&db.app)
    .await?;
    ensure!(
        matches!(key.as_str(), "sample" | "public"),
        "自动回测的数据源不可更新"
    );
    let run = super::report::decode(&metadata)?;
    let routes = super::feeds::Plan::pinned(db, &run, false).await?;
    let source = Source::open(db, &a, &key)?;
    let part = routes
        .scope(Box::pin(read_market(db, lease, head, end, source)))
        .await?;
    if let Some(tag) = routes.interest_tag() {
        super::feeds::merge_interest_tag(&mut head.job.data.version, &tag);
    }
    Ok(part)
}

async fn read_market(
    db: &Store,
    lease: &Lease,
    head: &Head,
    end: i64,
    source: Source,
) -> Result<Part> {
    let a = lease.access();
    let start = lease.cursor;
    let inst = &head.job.instrument;
    let step = lease.step;
    let cache = if matches!(source, Source::Public) {
        let contract = source.instrument(&inst.exchange, &inst.symbol).await?;
        ensure!(&contract == inst, "合约规格发生变化，请核对后新建自动回测");
        Some(
            cache::Cache::open(db, &a).await?.with_native_prices(
                !head.job.data.open_interest.is_empty()
                    || head
                        .job
                        .data
                        .data_sources
                        .as_ref()
                        .is_some_and(|s| s.custom_bars()),
            ),
        )
    } else {
        None
    };
    let mut changes = vec![];
    let bars = if let Some(c) = &cache {
        c.bars(inst, step, start, end, &mut changes).await?.0
    } else {
        super::tape::sample(&inst.symbol, start, end, step).collect()
    };
    check_range(&bars, step, start, end)?;
    let cross = cross::collect_research(
        &source,
        inst,
        &head.job.strategy,
        start,
        end,
        cache.as_ref().map(|c| (c, &mut changes)),
    )
    .await?;
    cache::coalesce(&mut changes);
    let open_interest = super::interest::next(&head.job, inst, start, end, cache.as_ref()).await?;
    let signal_bars = Box::pin(super::inputs::next(&head.job, start, end, cache.as_ref())).await?;
    Ok(Part {
        bars,
        signal_bars,
        open_interest,
        cross,
        changes,
        steps: vec![],
    })
}

struct Append {
    end: i64,
    data: Vec<u8>,
    new_signals: i64,
    state: Vec<u8>,
    summary: Summary,
}
async fn advance(db: &Store, lease: &Lease, mut head: Head, now: i64) -> Result<Append> {
    let w = i64::from(lease.step);
    let end = ((now - PUBLISH_DELAY) / w * w).min(lease.cursor + w * MAX_BARS);
    let mut part = read_part(db, lease, &mut head, end).await?;
    spawn_blocking(move || {
        let summary = head.advance(&mut part)?;
        ensure!(summary.end == end, "增量回测收盘时间错误");
        let data = journal::pack(&part)?;
        head.chain = chain(&head.chain, &data)?;
        Ok(Append {
            end,
            data,
            new_signals: part.steps.iter().filter(|s| s.signal.is_some()).count() as i64,
            state: journal::pack(&head)?,
            summary,
        })
    })
    .await?
}

async fn commit(db: &Store, l: &Lease, batch: Append) -> Result<bool> {
    let count = (batch.end - l.cursor) / i64::from(l.step);
    let digest = journal::hash(&batch.state);
    let summary = serde_json::to_string(&batch.summary)?;
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let result=sqlx::query("UPDATE desk_follows SET updated=unixepoch(),cursor=?,next_at=?,summary=?,
        state=?,state_hash=?,last_count=?,added=added+?,error=NULL,failures=0,lease=NULL,lease_until=NULL
        WHERE seed=? AND lease=? AND enabled=1 AND cursor=? AND lease_until>unixepoch()")
        .bind(batch.end).bind(batch.end+i64::from(l.step)+PUBLISH_DELAY).bind(summary)
        .bind(batch.state).bind(digest).bind(count).bind(count)
        .bind(&l.seed).bind(&l.lease).bind(l.cursor).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO desk_follow_parts(seed,until,signal_total,new_signals,data) VALUES(?,?,?,?,?)",
    )
    .bind(&l.seed)
    .bind(batch.end)
    .bind(batch.summary.signals as i64)
    .bind(batch.new_signals)
    .bind(batch.data)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

async fn fail(db: &Store, l: &Lease, error: anyhow::Error) -> Result<()> {
    let delay = 5_i64 * (1_i64 << l.failures.clamp(0, 6));
    let message = format!("{error:#}").chars().take(600).collect::<String>();
    let _guard = db.write_guard()?;
    sqlx::query(
        "UPDATE desk_follows SET error=?,failures=failures+1,updated=unixepoch(),
        next_at=unixepoch()+?,lease=NULL,lease_until=NULL WHERE seed=? AND lease=? AND enabled=1
        AND cursor=? AND lease_until>unixepoch()",
    )
    .bind(message)
    .bind(delay.min(300))
    .bind(&l.seed)
    .bind(&l.lease)
    .bind(l.cursor)
    .execute(&db.app)
    .await?;
    Ok(())
}

pub(crate) async fn once(db: &Store, now: i64) -> Result<bool> {
    let Some(lease) = claim(db, now).await? else {
        return Ok(false);
    };
    execute(db, lease, now).await?;
    Ok(true)
}

async fn execute(db: &Store, mut lease: Lease, now: i64) -> Result<()> {
    let state = lease.state.take();
    let load = async {
        let head = read_head(db, &lease, state).await?;
        advance(db, &lease, head, now).await
    };
    tokio::pin!(load);
    let mut timer = time::interval(Duration::from_secs(3));
    timer.tick().await;
    let result = loop {
        tokio::select! {
            result=&mut load=>break result,
            _=timer.tick()=>if !renew(db,&lease).await? {return Ok(())},
        }
    };
    match result {
        Ok(batch) => {
            commit(db, &lease, batch).await?;
        }
        Err(e) => fail(db, &lease, e).await?,
    }
    Ok(())
}

pub(crate) async fn worker(db: Store) {
    // A slow historical download must not stall all active strategies. Leave
    // capacity for ordinary research, chart reads and execution heartbeats.
    const CONCURRENT: usize = 3;
    let mut running = tokio::task::JoinSet::new();
    loop {
        while running.len() < CONCURRENT {
            let now = chrono::Utc::now().timestamp();
            match claim(&db, now).await {
                Ok(Some(lease)) => {
                    let store = db.clone();
                    running.spawn(async move { execute(&store, lease, now).await });
                }
                Ok(None) => break,
                Err(e) => {
                    eprintln!("自动回测调度失败 {e:#}");
                    break;
                }
            }
        }
        tokio::select! {
            Some(result)=running.join_next(), if !running.is_empty()=>match result{
                Ok(Ok(()))=>(),
                Ok(Err(e))=>eprintln!("自动回测保存失败 {e:#}"),
                Err(e)=>eprintln!("自动回测任务中断 {e:#}"),
            },
            _=time::sleep(Duration::from_secs(1)),if running.len()<CONCURRENT=>(),
        }
    }
}

#[cfg(test)]
mod tests;
