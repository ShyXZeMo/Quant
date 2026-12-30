//! The desktop embeds this service. Servers may run the same service in a
//! separate process so that upgrading the HTTP frontend leaves accounts alone.
use super::{connected, consent, paper::Task};
use crate::storage::Store;
use anyhow::{Context, Result, ensure};
use sqlx::SqliteConnection;
use std::{collections::HashMap, fs::File, time::Duration};
use tokio::{
    task::JoinHandle,
    time::{Instant, sleep},
};

fn stop_reason(error: &anyhow::Error) -> String {
    use std::io::ErrorKind;
    if error.is::<sqlx::Error>() {
        return "执行端存储暂时不可用".into();
    }
    if let Some(e) = error.downcast_ref::<std::io::Error>() {
        return match e.kind() {
            ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NotConnected
            | ErrorKind::NetworkDown
            | ErrorKind::AddrNotAvailable => "执行端网络连接异常",
            ErrorKind::TimedOut => "执行端读写超时",
            _ => "执行端存储暂时不可用",
        }
        .into();
    }
    format!("{error:#}")
}

pub struct Supervisor {
    db: Store,
    _owner: File,
}
pub struct Availability {
    pub online: bool,
    pub live: bool,
    pub owner_confirmation: bool,
}

impl Availability {
    /// The absence of a permission is a site or session condition, not
    /// a failed exchange API key check. Never expose credentials here.
    pub(crate) fn live_access(&self, owner: bool) -> &'static str {
        if !owner {
            "read_only"
        } else if !self.online {
            "offline"
        } else if !consent::allowed() {
            "web_disabled"
        } else if !self.owner_confirmation {
            "runner_disabled"
        } else {
            "owner"
        }
    }
}

pub async fn status(db: &Store) -> Result<Availability> {
    if db.root.join("TRADING_DISABLED").try_exists()? {
        return Ok(Availability {
            online: false,
            live: false,
            owner_confirmation: false,
        });
    }
    availability(&mut *db.app.acquire().await?).await
}
pub(super) async fn availability(c: &mut SqliteConnection) -> Result<Availability> {
    let live: Option<bool> = sqlx::query_scalar(
        "SELECT live FROM desk_runner WHERE singleton=1 AND unixepoch()-heartbeat BETWEEN 0 AND 20",
    )
    .fetch_optional(c)
    .await?;
    Ok(Availability {
        online: live.is_some(),
        live: live == Some(true) && connected::live_enabled(),
        owner_confirmation: live == Some(true) && consent::allowed(),
    })
}

async fn pulse(c: &mut SqliteConnection) -> Result<()> {
    sqlx::query(
        "INSERT INTO desk_runner(singleton,heartbeat,live) VALUES(1,unixepoch(),?)
        ON CONFLICT(singleton) DO UPDATE SET heartbeat=unixepoch(),live=excluded.live",
    )
    .bind(consent::allowed())
    .execute(c)
    .await?;
    Ok(())
}

impl Supervisor {
    pub async fn claim(db: Store) -> Result<Self> {
        ensure!(
            !db.root.join("TRADING_DISABLED").try_exists()?,
            "此目录已禁用执行"
        );
        let owner = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(db.root.join(".paper.lock"))?;
        fs2::FileExt::try_lock_exclusive(&owner)
            .context("已有策略执行端，独立部署时请以 web --no-runner 启动工作台")?;
        let _guard = db.execution_guard().await?;
        let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE desk_tasks SET state='reconcile',feed_state=NULL,generation=generation+1,touched=unixepoch(),
           error='执行端重启，请对账后重新确认' WHERE remote=1 AND state IN ('starting','running')",
        )
        .execute(&mut *tx)
        .await?;
        pulse(&mut tx).await?;
        tx.commit().await?;
        Ok(Self { db, _owner: owner })
    }

    pub async fn serve(self) -> Result<()> {
        let (completed, rx) = tokio::sync::mpsc::unbounded_channel();
        // Dropping the supervisor also cancels background funding checks.
        let mut runner = std::pin::pin!(self.run(completed));
        tokio::select! {
            result=&mut runner=>result,
            _=super::funding::recovery::run(&self.db,rx)=>runner.await,
        }
    }
    async fn run(&self, completed: tokio::sync::mpsc::UnboundedSender<String>) -> Result<()> {
        let db = &self.db;
        let mut tasks: HashMap<String, (Task, JoinHandle<Result<()>>)> = HashMap::new();
        let mut previous = Instant::now();
        loop {
            let finished: Vec<_> = tasks
                .iter()
                .filter(|(_, (_, j))| j.is_finished())
                .map(|(id, _)| id.clone())
                .collect();
            for id in finished {
                let Some((task, handle)) = tasks.remove(&id) else {
                    continue;
                };
                let failure = match handle.await {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(stop_reason(&e)),
                    Err(_) => Some("运行任务异常中断".into()),
                };
                // If storage is unavailable we must retain ownership until
                // the failed generation can no longer be picked up again.
                if let Some(message) = failure {
                    let state = "failed";
                    while let Err(e) = task.status(db, state, Some(message.clone())).await {
                        eprintln!("任务状态写入失败 {e:#}");
                        sleep(Duration::from_secs(1)).await;
                    }
                }
                if task.remote || task.follow {
                    let _ = completed.send(id);
                }
            }
            if db
                .root
                .join("TRADING_DISABLED")
                .try_exists()
                .unwrap_or(true)
            {
                if tasks.is_empty() {
                    return Ok(());
                }
            } else {
                if previous.elapsed() >= Duration::from_secs(5) {
                    match heartbeat(db).await {
                        Ok(()) => previous = Instant::now(),
                        Err(e) => eprintln!("执行端心跳写入失败 {e:#}"),
                    }
                }
                match sqlx::query_as::<_,Task>("SELECT * FROM desk_tasks WHERE state IN ('starting','running') ORDER BY remote DESC, touched")
                    .fetch_all(&db.app).await {
                    Ok(rows)=>for task in rows {
                        if tasks.contains_key(&task.id){continue}
                        let store=db.clone();
                        let active=task.clone();
                        tasks.insert(task.id.clone(),(task,tokio::spawn(async move {active.run(&store).await})));
                    },
                    Err(e)=>eprintln!("运行任务列表读取失败 {e:#}"),
                }
            }
            sleep(Duration::from_millis(600)).await;
        }
    }
}
async fn heartbeat(db: &Store) -> Result<()> {
    let _guard = db.execution_guard().await?;
    pulse(&mut *db.app.acquire().await?).await
}

#[test]
fn incident_does_not_mislabel_an_interrupted_socket_as_a_storage_failure() {
    for (kind, expected) in [
        (std::io::ErrorKind::ConnectionReset, "执行端网络连接异常"),
        (std::io::ErrorKind::TimedOut, "执行端读写超时"),
        (std::io::ErrorKind::PermissionDenied, "执行端存储暂时不可用"),
    ] {
        let err =
            anyhow::Error::from(std::io::Error::new(kind, "private detail")).context("hidden path");
        assert_eq!(stop_reason(&err), expected);
    }
}
