//! One recovery policy for the public tape, candle dependencies and read-only
//! protection checks. Never wrap a broker submission, a receipt commit or an
//! engine transition in a retry. All times below are exchange milliseconds.
use super::{dispatch::Protection, paper::Task, quotes};
use crate::{exchange::private::ReadUnavailable, market::collector::Throttled, storage::Store};
use anyhow::{Result, ensure};
use chrono::Utc;
use serde_json::json;
use std::time::Duration;
use tokio::time::{Instant, sleep};

pub(super) const ENTRY_MS: i64 = 5000;
const CHECK: Duration = Duration::from_secs(5);

/// Retry the first broken connection immediately, then avoid hot loops.
pub(super) fn socket_delay(failures: u32) -> Duration {
    if failures == 0 {
        Duration::ZERO
    } else {
        Duration::from_millis(250 << (failures - 1).min(5))
    }
}

pub(super) fn now() -> i64 {
    Utc::now().timestamp_millis()
}

/// Set only *before* a network dispatch. Any existing journal row must
/// already show a proven local rejection. Never cancel an uncertain write.
#[derive(Debug)]
pub(super) struct Expired;
impl std::fmt::Display for Expired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("信号已过期，未发送增仓委托")
    }
}
impl std::error::Error for Expired {}

pub(super) fn check_entry(at: i64, ttl: i64) -> Result<()> {
    if now() >= at + ttl {
        return Err(Expired.into());
    }
    Ok(())
}

pub(super) fn transient(e: &anyhow::Error) -> bool {
    e.is::<crate::exchange::public::precision::MissingPrint>()
        || e.is::<ReadUnavailable>()
        || e.is::<quotes::Unpublished>()
        || e.is::<Throttled>()
        || e.is::<tokio::time::error::Elapsed>()
        || quotes::temporary(e)
}

fn reason(e: &anyhow::Error) -> &'static str {
    if e.is::<crate::exchange::public::precision::MissingPrint>() {
        "逐笔重叠记录尚未齐全"
    } else if e.is::<ReadUnavailable>() {
        "账户查询暂不可用"
    } else if e.is::<Throttled>() {
        "交易所限流"
    } else if e.is::<quotes::Unpublished>() {
        "行情尚未完整发布"
    } else if e.is::<tokio::time::error::Elapsed>() {
        "读取超时"
    } else {
        "网络连接中断"
    }
}

pub(super) fn backoff(e: &anyhow::Error, round: u32) -> Duration {
    let seconds = e
        .downcast_ref::<Throttled>()
        .map(|t| t.remaining())
        .or_else(|| e.downcast_ref::<ReadUnavailable>().map(|r| r.0))
        .unwrap_or(0);
    Duration::from_millis(200 << round.min(5)).max(Duration::from_secs(seconds))
}

#[derive(Default)]
pub(super) struct Recovery {
    owner: Option<(Store, Task, String)>,
    since: Option<Instant>,
    checked: Option<Instant>,
    attempts: u32,
    fence: i64,
    awaiting_inputs: bool,
    last_selection: Option<String>,
    skipped: u64,
    repaired: u64,
    windows: u64,
    last_event: Option<Instant>,
}

impl Recovery {
    pub fn new(db: &Store, task: &Task, venue: &str) -> Self {
        Self {
            owner: Some((db.clone(), task.clone(), venue.to_owned())),
            ..Self::default()
        }
    }
    pub fn active(&self) -> bool {
        self.since.is_some()
    }
    pub fn fence(&self) -> Option<i64> {
        (self.fence > 0).then_some(self.fence)
    }
    pub fn blocked(&self, ms: i64, ttl: i64) -> bool {
        self.active() || ms <= self.fence || now() >= ms + ttl
    }
    pub fn skip(&mut self, count: u64) {
        self.skipped += count;
    }
    pub async fn inputs(&mut self, available: bool, at: i64) {
        self.awaiting_inputs = !available;
        if !available {
            self.begin("策略独立行情", "缺少必要信号来源，暂停增仓", at)
                .await;
        }
    }

    pub async fn selected(&mut self, chosen: &crate::market::sources::Resolved, at: i64) {
        use crate::market::sources::Resolved;
        let label = format!(
            "信号价格 {}，成交量 {}",
            Resolved::label(&chosen.price),
            Resolved::label(&chosen.volume)
        );
        if self.last_selection.as_ref() != Some(&label) {
            if self.last_selection.is_some() {
                self.event(
                    if self.active() {
                        "recovering"
                    } else {
                        "streaming"
                    },
                    "行情来源切换",
                    &label,
                    at,
                    0,
                )
                .await;
            }
            self.last_selection = Some(label);
        }
    }

    async fn current(&self) -> Result<()> {
        if let Some((db, task, _)) = &self.owner {
            ensure!(task.current(db).await?, "任务已停止，已取消行情恢复");
        }
        Ok(())
    }
    // A bounded per-generation history for both the desk and MCP. Failure
    // to append a diagnostic must not remove exchange-side protection.
    async fn event(
        &mut self,
        phase: &'static str,
        stage: &str,
        cause: &str,
        at: i64,
        wait_ms: u128,
    ) {
        #[cfg(test)]
        if self.owner.is_none() && std::env::var_os("QX_PUBLIC_RECONNECT").is_some() {
            eprintln!(
                "isolated_recovery ms={} at={at} phase={phase} stage={stage} reason={cause} prints={} windows={} skipped={}",
                now(),
                self.repaired,
                self.windows,
                self.skipped
            );
        }
        let Some((db, task, venue)) = &self.owner else {
            return;
        };
        let ms = now();
        let event = json!({
            "ms":ms,"generation":task.generation,"phase":phase,"venue":venue,"symbol":task.symbol,
            "stage":stage,"cause":cause,"market_ms":at,"lag_ms":ms.saturating_sub(at).max(0),
            "elapsed_ms":self.since.map_or(0, |s|s.elapsed().as_millis()),
            "attempts":self.attempts,"retry_ms":wait_ms,"skipped":self.skipped,
            "repaired_prints":self.repaired,"replayed_windows":self.windows,
        });
        eprintln!("market_recovery task={} {event}", task.id);
        self.last_event = Some(Instant::now());
        let saved = async {
            let _guard = db.execution_guard().await?;
            sqlx::query("UPDATE desk_tasks SET touched=unixepoch(),
                feed_state=CASE WHEN state='running' THEN ? ELSE feed_state END,
                recovery=json_insert(CASE
                 WHEN recovery IS NULL OR json_extract(recovery,'$[#-1].generation')<>generation THEN '[]'
                 WHEN json_array_length(recovery)>=12 THEN json_remove(recovery,'$[0]')
                 ELSE recovery END,'$[#]',json(?))
                WHERE id=? AND workspace=? AND generation=? AND state IN ('starting','running')")
                .bind(phase).bind(event.to_string()).bind(&task.id).bind(&task.workspace)
                .bind(task.generation).execute(&db.app).await?;
            Ok::<_, anyhow::Error>(())
        };
        if saved.await.is_err() {
            eprintln!("market_recovery task={} log_write_failed", task.id);
        }
    }

    fn start(&mut self) -> bool {
        if !self.active() {
            self.since = Some(Instant::now());
            self.checked = None;
            self.skipped = 0;
            self.repaired = 0;
            self.windows = 0;
            self.attempts = 0;
            true
        } else {
            false
        }
    }
    pub async fn begin(&mut self, stage: &str, cause: &str, at: i64) {
        if self.start() {
            self.event("recovering", stage, cause, at, 0).await;
        }
    }

    pub async fn repaired(&mut self, venue: &str, from: i64, prints: usize) {
        let stage = format!("{venue} 逐笔补读");
        self.begin(&stage, "断线后复核逐笔成交", from).await;
        self.repaired += prints as u64;
        self.event(
            "recovering",
            &stage,
            "已核对同合约两端成交和补读顺序",
            from,
            0,
        )
        .await;
    }
    pub fn replayed(&mut self, count: usize) {
        if self.active() {
            self.windows += count as u64;
        }
    }

    pub async fn mark_gap(&mut self, stage: &str, ms: i64) {
        if self
            .last_event
            .is_none_or(|t| t.elapsed() > Duration::from_secs(10))
            || self.attempts == 0
        {
            self.attempts += 1;
            self.event(
                "recovering",
                stage,
                "该时点无标记价归档，沿用上次估值，禁止增仓",
                ms,
                0,
            )
            .await;
        }
    }

    pub async fn expired(&mut self, stage: &str, ms: i64) {
        self.skip(1);
        if !self.active() {
            self.event("streaming", stage, "已跳过未发送的过期委托", ms, 0)
                .await;
        }
    }

    async fn retry(&mut self, stage: &str, at: i64, e: &anyhow::Error, delay: Duration) {
        let detail = e.downcast_ref::<Throttled>().map(ToString::to_string);
        let message = detail.as_deref().unwrap_or_else(|| reason(e));
        self.start();
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts <= 3
            || delay >= Duration::from_secs(10)
            || self
                .last_event
                .is_none_or(|v| v.elapsed() >= Duration::from_secs(20))
        {
            self.event("recovering", stage, message, at, delay.as_millis())
                .await;
        }
    }

    // During an interruption no submission is in flight. Only compare the
    // frozen exposure with this account and its exchange-native stops.
    pub async fn audit(
        &mut self,
        check: Option<&Protection<'_>>,
        at: i64,
        force: bool,
    ) -> Result<()> {
        let Some(check) = check else { return Ok(()) };
        if !force && (!check.exposed() || self.checked.is_some_and(|v| v.elapsed() < CHECK)) {
            return Ok(());
        }
        let mut round = 0;
        loop {
            self.current().await?;
            match check.verify().await {
                Ok(()) => {
                    if self.active() && self.checked.is_none() {
                        self.event(
                            "recovering",
                            "风控复核",
                            if check.exposed() {
                                "持仓和保护单已核实"
                            } else {
                                "已核实空仓"
                            },
                            at,
                            0,
                        )
                        .await;
                    }
                    self.checked = Some(Instant::now());
                    return Ok(());
                }
                Err(e) if e.is::<ReadUnavailable>() => {
                    let delay = backoff(&e, round);
                    self.retry("风控复核", at, &e, delay).await;
                    round += 1;
                    self.pause(delay).await?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn pause(&self, mut delay: Duration) -> Result<()> {
        while !delay.is_zero() {
            let d = delay.min(Duration::from_millis(500));
            sleep(d).await;
            delay -= d;
            self.current().await?;
        }
        Ok(())
    }

    /// Wait for a public read without starving the private risk checks.
    /// Retry only typed availability failures. A stopped generation can
    /// never be re-armed here. Validators, order writes and ledger errors
    /// are outside the retry boundary.
    pub async fn read<T, F: Future<Output = Result<T>>>(
        &mut self,
        stage: &str,
        at: i64,
        check: Option<&Protection<'_>>,
        mut load: impl FnMut() -> F,
    ) -> Result<T> {
        loop {
            if let Some(v) = self.attempt(stage, at, check, Box::pin(load())).await? {
                return Ok(v);
            }
        }
    }
    /// Warming a new runner may legitimately take an entire candle. Poll
    /// cancellation during the wait, without labelling it a network error.
    /// Use only for idempotent preparation before account activation.
    pub async fn prepare<T, F: Future<Output = Result<T>>>(
        &mut self,
        stage: &str,
        mut load: impl FnMut() -> F,
    ) -> Result<T> {
        loop {
            if let Some(v) = self.preparing(stage, Box::pin(load())).await? {
                return Ok(v);
            }
        }
    }
    pub async fn preparing<T>(
        &mut self,
        stage: &str,
        read: impl Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        self.current().await?;
        self.run_read(stage, now(), None, true, read).await
    }
    pub async fn attempt<T>(
        &mut self,
        stage: &str,
        at: i64,
        check: Option<&Protection<'_>>,
        read: impl Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        self.run_read(stage, at, check, false, read).await
    }
    async fn run_read<T>(
        &mut self,
        stage: &str,
        at: i64,
        check: Option<&Protection<'_>>,
        preparing: bool,
        read: impl Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        let result = {
            let mut future = std::pin::pin!(read);
            let started = Instant::now();
            loop {
                tokio::select! {
                    biased;
                    result=&mut future=>break result,
                    _=sleep(Duration::from_millis(if preparing {400}else{1000}))=>{
                        self.current().await?;
                        if !preparing && started.elapsed()>=Duration::from_secs(3) {
                            self.begin(stage,"行情读取延迟",at).await;
                        }
                        if self.active(){Box::pin(self.audit(check,at,false)).await?;}
                    }
                }
            }
        };
        match result {
            Err(e) if transient(&e) => {
                let mut wait = backoff(&e, self.attempts);
                self.retry(stage, at, &e, wait).await;
                while !wait.is_zero() {
                    Box::pin(self.audit(check, at, false)).await?;
                    let d = wait.min(CHECK);
                    self.pause(d).await?;
                    wait -= d;
                }
                Ok(None)
            }
            other => other.map(Some),
        }
    }

    /// Flush the backlog through a verified live boundary. Frames already
    /// queued during the final private read are still behind the fence.
    pub async fn resume(&mut self, check: Option<&Protection<'_>>, at: i64) -> Result<()> {
        if !self.active() || self.awaiting_inputs {
            return Ok(());
        }
        self.current().await?;
        self.audit(check, at, true).await?;
        self.current().await?;
        self.fence = self.fence.max(now()).max(at);
        self.event("streaming", "恢复完成", "已补齐并核验，等待新信号", at, 0)
            .await;
        self.since = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn availability_only_retries_reads_and_builds_a_fresh_fence() -> Result<()> {
        let mut state = Recovery::default();
        let mut attempts = 0;
        let time = now();
        let observed = state
            .read("逐笔", time, None, || {
                attempts += 1;
                let n = attempts;
                async move {
                    if n == 1 {
                        return Err(quotes::Unpublished("未发布".to_owned()).into());
                    }
                    Ok(17)
                }
            })
            .await?;
        assert_eq!((observed, attempts), (17, 2));
        assert!(state.active() && state.blocked(time, ENTRY_MS));
        state.resume(None, time).await?;
        assert!(!state.active() && state.blocked(time, ENTRY_MS));
        assert!(!state.blocked(now() + 1, ENTRY_MS));
        assert!(state.blocked(now() - ENTRY_MS, ENTRY_MS));
        let mut invalid = 0;
        let r: Result<()> = state
            .read("行情", now(), None, || {
                invalid += 1;
                async { anyhow::bail!("合约不一致") }
            })
            .await;
        assert!(r.is_err() && invalid == 1 && !state.active());
        assert_eq!(socket_delay(0), Duration::ZERO);
        assert_eq!(socket_delay(50), Duration::from_secs(8));
        Ok(())
    }
    #[tokio::test]
    async fn recovery_log_bounded_and_cannot_revive_an_old_generation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Store::open(tmp.path()).await?;
        sqlx::raw_sql("INSERT INTO workspaces(id) VALUES('w');
            INSERT INTO desk_accounts(id,workspace,exchange,environment,label) VALUES('a','w','gate','paper','test');
            INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES('d','w','a',1,'{}','{}');
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote) VALUES('t','d','w','a','ETH_USDT','running',1,0);")
            .execute(&db.app).await?;
        let task = sqlx::query_as("SELECT * FROM desk_tasks WHERE id='t'")
            .fetch_one(&db.app)
            .await?;
        let mut state = Recovery::new(&db, &task, "gate");
        // Same 10-second window as the actual 20:23:25 deadline.
        for _ in 0..8 {
            state.begin("采样", "迟到", 1798633390000).await;
            state.skip(1);
            state.repaired("gate", 1798633390000, 42).await;
            state.replayed(3);
            state.resume(None, now()).await?;
        }
        let (count,phase,skipped):(i64,String,i64)=sqlx::query_as("SELECT json_array_length(recovery),feed_state,json_extract(recovery,'$[#-1].skipped') FROM desk_tasks")
            .fetch_one(&db.app).await?;
        assert_eq!((count, phase.as_str(), skipped), (12, "streaming", 1));
        let counters:(i64,i64)=sqlx::query_as(
            "SELECT json_extract(recovery,'$[#-1].repaired_prints'),json_extract(recovery,'$[#-1].replayed_windows') FROM desk_tasks")
            .fetch_one(&db.app).await?;
        assert_eq!(counters, (42, 3));
        state.begin("采样", "迟到", now()).await;
        sqlx::query(
            "UPDATE desk_tasks SET generation=generation+1,state='stopped',feed_state=NULL",
        )
        .execute(&db.app)
        .await?;
        assert!(state.resume(None, now()).await.is_err());
        let stopped: bool =
            sqlx::query_scalar("SELECT state='stopped' AND feed_state IS NULL FROM desk_tasks")
                .fetch_one(&db.app)
                .await?;
        assert!(stopped);
        Ok(())
    }
}
