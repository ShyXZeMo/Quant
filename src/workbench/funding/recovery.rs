//! Low-priority work after an account clock stops. One IO operation at a time,
//! No active subscription, order permissions or renewal of trading authorizations.
use super::{Duration, Instant, observation, resolve, retry_delay, sleep_until, timeout};
use crate::{
    domain::Instrument,
    market::funding::{Binding, Outcome, Request, Waiting},
    storage::Store,
    trading::Identity,
};
use std::collections::BTreeMap;
use tokio::sync::mpsc::UnboundedReceiver;

struct Due {
    key: Identity,
    inst: Instrument,
    request: Request,
    binding: Option<Binding>,
    next: Instant,
    failures: u32,
}
type Queue = BTreeMap<(String, i64), Due>;

async fn discover(db: &Store, id: Option<&str>, pending: &mut Queue) -> anyhow::Result<()> {
    let mut failed = false;
    for key in db.funding_sources(id).await? {
        match db.unsettled(&key).await {
            Ok(rows) => {
                for (inst, request, binding) in rows {
                    pending
                        .entry((key.account.clone(), request.at))
                        .or_insert_with(|| Due {
                            key: key.clone(),
                            inst,
                            request,
                            binding,
                            next: Instant::now(),
                            failures: 0,
                        });
                }
            }
            Err(_) => failed = true,
        }
    }
    anyhow::ensure!(!failed, "有未完成核验的资金费账本");
    Ok(())
}
async fn reconcile(db: &Store, due: &Due) -> Outcome {
    let Some(link) = &due.binding else {
        return resolve(&due.inst, due.request).await;
    };
    let read = async {
        let key = &due.key;
        let access = crate::workspace::Access {
            workspace: key.workspace.clone(),
            role: "editor".into(),
        };
        let account:crate::workbench::accounts::Account=sqlx::query_as(
            "SELECT a.* FROM desk_accounts a JOIN desk_tasks t ON a.id=t.account_id AND t.workspace=a.workspace
             WHERE a.workspace=? AND a.id=? AND a.exchange=? AND a.environment=? AND a.revision=? AND a.verified_id=?
             AND a.retired=0 AND a.credential_ref IS NOT NULL AND 'desk-'||t.id=? AND t.symbol=? AND t.remote=1
             AND t.state IN ('stopped','failed','finished','reconcile')"
        ).bind(&key.workspace).bind(&link.account).bind(&key.exchange).bind(&link.environment)
          .bind(link.revision).bind(&link.verified).bind(&key.account).bind(&key.symbol)
          .fetch_one(&db.app).await?;
        // No dispatch permit. Read the fingerprint again, never adopt a
        // replacement account, and do not overwrite the launch snapshot.
        let api = crate::workbench::connected::client(db, &access, &account)?;
        let Ok((id, _)) = api.snapshot().await else {
            return Ok(Outcome::Pending(Waiting::Unavailable));
        };
        anyhow::ensure!(id == link.verified, "交易所账户身份已变化");
        let billing = super::Billing::new(
            std::sync::Arc::new(api),
            key.exchange.parse()?,
            &key.symbol,
            &link.environment,
        )?;
        Ok::<_, anyhow::Error>(super::resolve_account(&due.inst, &billing, due.request).await)
    };
    read.await.unwrap_or(Outcome::Pending(Waiting::Identity))
}

async fn settle(db: &Store, due: &mut Due) -> bool {
    let result = timeout(Duration::from_secs(25), reconcile(db, due))
        .await
        .unwrap_or(Outcome::Pending(Waiting::Unavailable));
    let update = observation(due.request.at, result);
    match db.record_funding(&due.key, &due.inst, update).await {
        Ok(None) => return true,
        Ok(Some(r)) => due.request = r,
        Err(_) => {
            if matches!(
                result,
                Outcome::Paid(_)
                    | Outcome::Published(_)
                    | Outcome::Pending(Waiting::Publication | Waiting::Mark | Waiting::Statement)
            ) {
                due.request.expected = true;
            }
            if due.failures == 0 {
                eprintln!("资金费补账暂时无法写入，将重试。");
            }
        }
    }
    due.next = Instant::now() + retry_delay(due.failures);
    due.failures = due.failures.saturating_add(1);
    false
}

pub(in crate::workbench) async fn run(db: &Store, mut completed: UnboundedReceiver<String>) {
    let mut open = Queue::new();
    let mut scan = Some(Instant::now());
    loop {
        let due = open
            .iter()
            .min_by_key(|(_, d)| d.next)
            .map(|(id, d)| (id.clone(), d.next));
        let head = due.as_ref().map(|(_, at)| *at);
        let next = scan.into_iter().chain(head).min();
        let changed = tokio::select! {
            id=completed.recv()=>match id{
                None=>return,
                Some(id)=>Some(id),
            },
            _=sleep_until(next.unwrap_or_else(Instant::now)),if next.is_some()=>None
        };
        if db
            .root
            .join("TRADING_DISABLED")
            .try_exists()
            .unwrap_or(true)
        {
            return;
        }
        if changed.is_some() || scan.is_some_and(|at| at <= Instant::now()) {
            if changed.is_none() {
                scan = None
            }
            if discover(db, changed.as_deref(), &mut open).await.is_err() {
                eprintln!("资金费补账检查未完成，将在后台重试。");
                scan = Some(Instant::now() + Duration::from_secs(300));
            }
        } else if let Some((key, _)) = due
            && let Some(item) = open.get_mut(&key)
            && settle(db, item).await
        {
            open.remove(&key);
        }
    }
}
