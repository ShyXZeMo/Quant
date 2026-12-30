//! Commit the client id before sending. There is deliberately no retry path
//! for POST. Any ambiguous outcome reserves the account for reconciliation.
mod layered;
mod mode;
pub(super) mod ordered;
mod route;
use super::{
    accounts::Account,
    connected::save_snapshot,
    paper::Task,
    quotes,
    recovery::{self, Recovery},
    replay::Research,
    tape::Source,
    ticks::{Clock, Event},
};
use crate::{
    config::Job,
    domain::{Side, fingerprint},
    engine::Order,
    exchange::private::{Client, Guard, Guards, PositionMode, Request, Snapshot, confirm_read},
    storage::Store,
    trading::{ExternalFill, Trader, connected::Session},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use route::Route;
use serde_json::json;
use tokio::time::{Duration, sleep};

pub(super) struct Runner<'a> {
    pub db: &'a Store,
    pub task: &'a Task,
    pub access: &'a Access,
    pub account: Account,
    pub api: std::sync::Arc<Client>,
}
/// A read-only snapshot of the exact risk four exchange adapters must
/// maintain. It cannot submit, resize or retire a protection order.
pub(super) struct Protection<'a> {
    pub runner: &'a Runner<'a>,
    pub guards: &'a Guards,
    pub instrument: &'a crate::domain::Instrument,
    pub mode: PositionMode,
    pub expected: [i64; 2],
}

impl<'a> Protection<'a> {
    fn ordinary(
        runner: &'a Runner<'a>,
        session: &'a Session,
        guards: &'a Guards,
        receipts: &[ExternalFill],
    ) -> Result<Self> {
        let job = session.job();
        Ok(Self {
            runner,
            guards,
            instrument: &job.instrument,
            mode: PositionMode::required(job.strategy.hedge),
            expected: session.exposure_after(receipts)?,
        })
    }
    pub fn exposed(&self) -> bool {
        self.expected != [0, 0]
    }
    pub async fn verify(&self) -> Result<()> {
        let r = self.runner;
        let snapshot = r.snapshot().await?;
        inventory(self.instrument, self.mode, self.expected, &snapshot)?;
        self.guards.check_exposure(self.expected)?;
        if self.exposed() {
            self.guards
                .verify(
                    &r.api,
                    self.instrument,
                    self.mode,
                    &r.peers().await?.symbols,
                )
                .await?;
        }
        Ok(())
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}
struct Batch {
    orders: Vec<Order>,
    price: f64,
    observed: i64,
    ttl: i64,
}

impl Runner<'_> {
    async fn place(
        &self,
        session: &mut Session,
        guards: &mut Guards,
        receipts: &mut Vec<ExternalFill>,
        recovery: &mut Recovery,
        mut batch: Batch,
    ) -> Result<()> {
        if batch.orders.is_empty() {
            return Ok(());
        }
        let check = Protection::ordinary(self, session, guards, receipts)?;
        recovery.audit(Some(&check), batch.observed, true).await?;
        order_batch(check.mode, &mut batch.orders)?;
        for order in batch.orders {
            if !self.task.current(self.db).await? {
                return Ok(());
            }
            let result = if order.action.increase() && recovery.blocked(batch.observed, batch.ttl) {
                Err(recovery::Expired.into())
            } else {
                self.submit(
                    session,
                    &order,
                    batch.price,
                    guards,
                    receipts,
                    batch.observed + batch.ttl,
                )
                .await
            };
            match result {
                Ok(()) => {}
                Err(e) if e.is::<recovery::Expired>() => {
                    if e.is::<crate::exchange::private::ReadUnavailable>() {
                        recovery
                            .begin("开仓检查", "账户只读查询中断", batch.observed)
                            .await;
                    }
                    session.skip_unsent(&order).await?;
                    recovery.expired("普通委托", batch.observed).await;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    async fn peers(&self) -> Result<super::isolation::Peers> {
        super::isolation::Peers::for_task(self.db, &self.account, self.task).await
    }
    async fn snapshot(&self) -> Result<Snapshot> {
        let (id, mut snapshot) = self.api.snapshot().await?;
        ensure!(
            Some(&id) == self.account.verified_id.as_ref(),
            "交易所账户身份已变化"
        );
        save_snapshot(self.db, self.access, &self.account, &id, &snapshot).await?;
        self.peers().await?.project(&mut snapshot)?;
        Ok(snapshot)
    }

    async fn send(&self, sequence: i64, req: Request, expires: Option<i64>) -> Result<String> {
        let task = self.task;
        let q = sqlx::query(
            "INSERT INTO desk_dispatch(task_id,sequence,client_id,state,request)
           SELECT id,?,?,'sending',? FROM desk_tasks WHERE id=? AND workspace=? AND
             ((generation=? AND state='running') OR (? AND state='reconcile'))
             AND (? IS NULL OR CAST(unixepoch('subsec')*1000 AS INTEGER) < ?)",
        )
        .bind(sequence)
        .bind(&req.tag)
        .bind(sqlx::types::Json(&req.body))
        .bind(&task.id)
        .bind(&task.workspace)
        .bind(task.generation)
        .bind(req.protection)
        .bind(expires)
        .bind(expires);
        {
            let _guard = self.db.write_guard()?;
            ensure!(
                !self.db.root.join("TRADING_DISABLED").try_exists()?,
                "执行已禁用"
            );
            if q.execute(&self.db.app).await?.rows_affected() != 1 {
                if let Some(until) = expires {
                    recovery::check_entry(until, 0)?;
                }
                anyhow::bail!("任务已经停止，未发送委托");
            }
        }
        // A storage stall can outlast the remaining TTL even after the
        // guarded INSERT. Record a local rejection before any wire call.
        if let Some(until) = expires
            && recovery::now() >= until
        {
            let _guard = self.db.execution_guard().await?;
            let updated=sqlx::query("UPDATE desk_dispatch SET state='rejected',response=? WHERE task_id=? AND sequence=? AND client_id=? AND state='sending' AND response IS NULL")
                .bind(sqlx::types::Json(json!({"local":"expired","sent":false})))
                .bind(&task.id).bind(sequence).bind(&req.tag).execute(&self.db.app).await?;
            ensure!(updated.rows_affected() == 1, "本地超时记录不一致，请对账");
            return Err(recovery::Expired.into());
        }
        let result = self.api.dispatch(&req).await;
        let _guard = self.db.execution_guard().await?;
        sqlx::query("UPDATE desk_dispatch SET state=?,response=? WHERE task_id=? AND sequence=?")
            .bind(if result.is_ok() {
                "accepted"
            } else {
                "unknown"
            })
            .bind(sqlx::types::Json(
                json!({"exchange_order":result.as_ref().ok()}),
            ))
            .bind(&task.id)
            .bind(sequence)
            .execute(&self.db.app)
            .await?;
        result
    }

    async fn submit(
        &self,
        s: &impl Route,
        order: &Order,
        mark: f64,
        guards: &mut Guards,
        pending: &mut Vec<ExternalFill>,
        deadline_ms: i64,
    ) -> Result<()> {
        let job = s.terms();
        let instrument = job.instrument;
        let mode = job.mode;
        let sequence = i64::try_from(order.id)?
            .checked_mul(2)
            .context("委托序号越界")?;
        let key = fingerprint(&(&self.task.id, sequence))?;
        let tag = format!("qx{}", &key[..20]);
        let friction = job.simulation.friction();
        let limit = instrument.round_price(
            mark * (if order.buy() {
                1. + friction
            } else {
                1. - friction
            }),
            order.buy(),
        );
        let opening = order.action.increase();
        let expires = opening.then_some(
            deadline_ms.min((order.visible_at + i64::from(job.step).min(30) + 1) * 1000),
        );
        let mut entry_guard = None;
        if opening {
            recovery::check_entry(expires.unwrap(), 0)?;
            let preflight = async {
                self.api
                    .verify_leverage(&instrument.symbol, job.leverage, mode)
                    .await?;
                self.api
                    .verify_no_ordinary_orders(&self.peers().await?.symbols)
                    .await?;
                guards
                    .verify(&self.api, instrument, mode, &self.peers().await?.symbols)
                    .await?;
                if self.task.isolation.is_some() {
                    entry_guard = Some(
                        super::isolation::opening(&self.account.id)
                            .lock_owned()
                            .await,
                    );
                }
                let funds = self.snapshot().await?;
                verify_inventory(s, pending, &funds)?;
                let notional = limit * order.remaining() as f64 * instrument.units();
                let required = notional * (1. / f64::from(job.leverage) + job.simulation.fee());
                ensure!(required <= funds.available, "可用保证金或持仓模式变化");
                Ok::<_, anyhow::Error>(())
            }
            .await;
            // Still before the first dispatch. A lost preflight must not
            // turn a late entry into an order on the next market update.
            if let Err(e) = preflight {
                if e.is::<crate::exchange::private::ReadUnavailable>() {
                    return Err(e.context(recovery::Expired));
                }
                return Err(e);
            }
            recovery::check_entry(expires.unwrap(), 0)?;
        }
        let request = match job.exit {
            Some(price) => {
                Request::net_exit(instrument, mode, self.api.margin, order, &tag, price)?
            }
            None => Request::order(instrument, mode, self.api.margin, order, &tag, limit)?,
        };
        let id = self.send(sequence, request, expires).await?;
        let mut fills = Vec::new();
        for delay in [120, 240, 480, 750, 1000] {
            sleep(Duration::from_millis(delay)).await;
            match self.api.receipts(instrument, mode, order, &id).await {
                Ok(rows) => fills = rows,
                Err(e)
                    if e.downcast_ref::<crate::exchange::private::ReadUnavailable>()
                        .is_some_and(|r| r.0 == 0) =>
                {
                    eprintln!(
                        "exchange_confirmation task={} sequence={sequence} stage=receipts delay_ms={delay} result=read_unavailable",
                        self.task.id
                    );
                    continue;
                }
                Err(e) => return Err(e),
            }
            if !fills.is_empty() {
                break;
            }
        }
        drop(entry_guard);
        ensure!(!fills.is_empty(), "委托已受理，尚未取得成交，请核对交易所");
        let complete = fills.iter().map(|f| f.receipt.lots).sum::<i64>() == order.remaining();
        let offset = pending.len();
        pending.extend(fills);
        let expected = s.exposure_after(pending)?;
        let lots = expected[order.side.index()];
        let guard = &mut guards.0[order.side.index()];
        if lots > 0 {
            let stop = s.initial_stop(order.side, pending)?;
            let tag = format!("s{tag}");
            match guard {
                None => {
                    ensure!(opening, "减仓前未记录保护单");
                    let req = Request::protection(
                        instrument,
                        mode,
                        self.api.margin,
                        order.side,
                        &tag,
                        stop,
                        lots,
                    )?;
                    let id = self
                        .send(sequence + 1, req, None)
                        .await
                        .context("保护单未确认，请立即核对交易所仓位和止损")?;
                    *guard = Some(Guard { id, stop, lots });
                }
                Some(g) => {
                    if mode == PositionMode::Dual && instrument.exchange == "okx" {
                        let req = Request::resize_okx(instrument, &g.id, &tag, lots, stop)?;
                        self.send(sequence + 1, req, None)
                            .await
                            .context("保护单修改未确认，请立即核对该侧止损")?;
                        g.stop = stop;
                    }
                    g.lots = lots;
                }
            }
        }
        let snapshot = confirm_read("inventory", || self.snapshot()).await?;
        verify_inventory(s, pending, &snapshot)?;
        if lots == 0 {
            guards
                .retire(
                    &self.api,
                    instrument,
                    mode,
                    order.side,
                    &self.peers().await?.symbols,
                )
                .await
                .context("请核对已平仓方向的保护单")?;
            confirm_read("orders", || async {
                self.api
                    .verify_no_ordinary_orders(&self.peers().await?.symbols)
                    .await
            })
            .await?;
        } else {
            confirm_read("native_guard", || async {
                guards
                    .verify(&self.api, instrument, mode, &self.peers().await?.symbols)
                    .await
            })
            .await?;
        }
        guards.check_exposure(expected)?;
        ensure!(complete, "委托部分成交，请对账");
        let fills = &pending[offset..];
        let _lock = self.db.execution_guard().await?;
        sqlx::query(
            "UPDATE desk_dispatch SET state='filled',response=? WHERE task_id=? AND sequence=?",
        )
        .bind(sqlx::types::Json(
            json!({"exchange_order":id,"fills":fills}),
        ))
        .bind(&self.task.id)
        .bind(sequence)
        .execute(&self.db.app)
        .await?;
        Ok(())
    }

    pub async fn execute(&self, mut job: Job, mut run: Research) -> Result<()> {
        let plan = job.compile()?;
        let mut recovery = Recovery::new(self.db, self.task, &run.exchange);
        let contract = recovery
            .prepare("合约规格", || {
                Source::Public.instrument(&run.exchange, &run.symbol)
            })
            .await?;
        ensure!(
            fingerprint(&contract)? == fingerprint(&job.instrument)?,
            "合约规格已更新，请重新核对启动依据"
        );
        let mode = PositionMode::required(job.strategy.hedge);
        let step = i64::from(job.data.interval_secs);
        if !self.task.direct {
            job.data = loop {
                if let Some(data) = recovery
                    .preparing(
                        "执行行情预热",
                        Box::pin(super::direct::activation_data(
                            &mut run,
                            &Source::Public,
                            &plan,
                            &contract,
                        )),
                    )
                    .await?
                {
                    break data;
                }
            };
        }
        let trader = Trader::open(
            self.db,
            &self.task.workspace,
            &format!("desk-{}", self.task.id),
            &job,
            true,
            false,
        )
        .await?;
        let mut clock = Clock::new(&contract, &run, &job.strategy)?;
        let mut session = Session::arm(trader, job).await?;
        // Do not touch venue settings until all local warm-up checks pass.
        self.prepare_settings(
            &run.symbol,
            mode,
            session.job().strategy.leverage,
            session.job().simulation.capital,
        )
        .await?;
        let mut notice = clock.notice(session.last());
        if !self.task.activate(self.db, notice).await? {
            return Ok(());
        }
        session.use_funding(super::funding::connected(&contract, self)?)?;
        recovery.resume(None, recovery::now()).await?;
        let mut receipts = vec![];
        let mut guards = Guards::default();
        let mut checked = tokio::time::Instant::now();
        loop {
            let cursor = session.last();
            let event = clock.next(cursor).await?;
            if let Some((cause, at)) = clock.take_interruption(cursor) {
                recovery.begin("盘中行情", cause, at).await;
            }
            if checked.elapsed() >= Duration::from_millis(500) || matches!(event, Event::Close) {
                if !self.task.current(self.db).await? {
                    return Ok(());
                }
                let current = clock.notice(cursor);
                if !recovery.active() && current != notice {
                    notice = current;
                    if !self.task.feed(self.db, notice).await? {
                        return Ok(());
                    }
                }
                checked = tokio::time::Instant::now();
            }
            let (batch, closing) = match event {
                Event::Check => {
                    if recovery.active() || notice == Some("connecting") {
                        let check = Protection::ordinary(self, &session, &guards, &receipts)?;
                        recovery.audit(Some(&check), cursor * 1000, false).await?;
                    }
                    if let Some(until) = clock.cash_horizon(cursor) {
                        session.flush_funding(until).await?;
                    }
                    continue;
                }
                Event::Price(bar, ms) => {
                    if recovery.active() && recovery::now().abs_diff(ms) < recovery::ENTRY_MS as u64
                    {
                        let check = Protection::ordinary(self, &session, &guards, &receipts)?;
                        recovery.resume(Some(&check), ms).await?;
                    }
                    session.risk_only(recovery.blocked(ms, recovery::ENTRY_MS));
                    let orders = session
                        .trade(bar, ms, std::mem::take(&mut receipts))
                        .await?;
                    if orders.is_empty() {
                        continue;
                    }
                    // No private request on a passive price tick. An actual
                    // order still has to pass inventory and protection checks.
                    if !self.task.current(self.db).await? {
                        return Ok(());
                    }
                    (
                        Batch {
                            orders,
                            price: bar.close,
                            observed: ms,
                            ttl: recovery::ENTRY_MS,
                        },
                        false,
                    )
                }
                Event::Close => {
                    let end = (cursor + step) * 1000;
                    let ttl = step.min(30) * 1000;
                    if recovery::now() >= end + ttl {
                        recovery.begin("收盘行情", "正在补齐历史收盘", end).await;
                    }
                    let check = Protection::ordinary(self, &session, &guards, &receipts)?;
                    let (mut bar, rows, interest, signals) = recovery
                        .read("收盘及策略依赖", end, Some(&check), || async {
                            tokio::try_join!(
                                quotes::closed(&contract, step as u32, cursor),
                                super::cross::collect(
                                    &Source::Public,
                                    &contract,
                                    &session.job().strategy,
                                    cursor,
                                    cursor + step
                                ),
                                super::interest::next(
                                    session.job(),
                                    &contract,
                                    cursor,
                                    cursor + step,
                                    None
                                ),
                                Box::pin(super::inputs::next(
                                    session.job(),
                                    cursor,
                                    cursor + step,
                                    None
                                ))
                            )
                        })
                        .await?;
                    recovery
                        .audit(Some(&check), end, !recovery.active())
                        .await?;
                    session.append_interest(interest)?;
                    session.set_cross(rows);
                    session.risk_only(recovery.blocked(end, ttl));
                    bar.visible_at = Some(now().max(bar.ts));
                    if session
                        .job()
                        .data
                        .data_sources
                        .as_ref()
                        .is_some_and(|s| s.custom_bars())
                    {
                        session.set_signals(signals);
                    }
                    let orders = session.advance(bar, std::mem::take(&mut receipts)).await?;
                    recovery.replayed(1);
                    (
                        Batch {
                            orders,
                            price: bar.close,
                            observed: end,
                            ttl,
                        },
                        true,
                    )
                }
            };
            let placed = !batch.orders.is_empty();
            self.place(
                &mut session,
                &mut guards,
                &mut receipts,
                &mut recovery,
                batch,
            )
            .await?;
            if placed || recovery.active() {
                clock.discard_pending();
            }
            if closing && recovery.active() && now() < session.last() + step {
                let check = Protection::ordinary(self, &session, &guards, &receipts)?;
                recovery.resume(Some(&check), session.last() * 1000).await?;
            }
            notice = clock.notice(session.last());
            if !recovery.active() && (closing || placed) && !self.task.feed(self.db, notice).await?
            {
                return Ok(());
            }
        }
    }
}

// Same priority as replay_step. Each leg can have at most one active
// intent. Earlier fills in the batch remain visible to later preflights.
fn order_batch(mode: PositionMode, orders: &mut [Order]) -> Result<()> {
    ensure!(
        orders.len() <= 1
            || (mode == PositionMode::Dual
                && orders.len() == 2
                && orders[0].side != orders[1].side
                && orders[0].id != orders[1].id),
        "同刻委托与持仓模式不一致，停止执行"
    );
    orders.sort_by_key(|o| (o.action.increase(), o.id));
    Ok(())
}

fn verify_inventory(s: &impl Route, fills: &[ExternalFill], snapshot: &Snapshot) -> Result<()> {
    let job = s.terms();
    inventory(job.instrument, job.mode, s.exposure_after(fills)?, snapshot)
}

fn inventory(
    instrument: &crate::domain::Instrument,
    mode: PositionMode,
    expected: [i64; 2],
    snapshot: &Snapshot,
) -> Result<()> {
    let venue = instrument
        .exchange
        .parse::<crate::exchange::venue::Venue>()?;
    let symbol = venue.contract(&instrument.symbol)?;
    mode.check(&snapshot.mode)?;
    ensure!(
        snapshot.positions.len() <= if mode == PositionMode::Dual { 2 } else { 1 },
        "发现其他仓位或账户设置变化"
    );
    let mut actual = [0, 0];
    for row in &snapshot.positions {
        ensure!(row.symbol == symbol, "仓位合约与当前任务不一致");
        let lots = row.size.abs() / instrument.lot_size;
        ensure!(
            lots >= 0.5 && (lots - lots.round()).abs() < 1e-6,
            "持仓不是完整手数"
        );
        let side = if row.size > 0. {
            Side::Long
        } else {
            Side::Short
        };
        ensure!(actual[side.index()] == 0, "交易所返回重复方向的仓位");
        actual[side.index()] = lots.round() as i64;
    }
    ensure!(
        actual == expected,
        "账户多空分侧持仓和已确认成交不一致，请对账"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
