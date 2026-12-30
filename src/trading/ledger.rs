//! One OS lock and one SQLite journal per venue, execution environment and account.
//! The intent, decision, receipts and recoverable engine image commit atomically.
use super::{
    Identity, View,
    recording::{ExternalFill, save_fills},
};
use crate::{
    domain::Bar,
    engine::{Confirmation, Engine, Step},
    storage::{Store, database::connect},
    workspace::{Access, path_id},
};
use anyhow::{Context, Result, ensure};
use serde_json::to_string;
use sqlx::{Connection, QueryBuilder, SqliteConnection, SqlitePool, sqlite::SqliteConnectOptions};
use std::{
    fs::{self, File, OpenOptions},
    path::PathBuf,
};

// The 0.1 reader requires this key even for ordinary single-account strategies.
// Keep the inert default only in the persisted representation for rollbacks.
#[derive(serde::Serialize)]
struct LedgerImage<'a> {
    #[serde(flatten)]
    engine: &'a Engine,
    shadow_confirmation: Confirmation,
}

mod funding;
pub(crate) use funding::funding_updates;
mod layered;
pub(crate) use layered::{Book, simulated_receipts};

struct Image<'a> {
    scope: &'a str,
    state: String,
    history: &'a str,
    events: &'a str,
    paused_at: Option<i64>,
    pending: Vec<(i64, bool)>,
}

pub(super) struct Ledger {
    pub db: SqlitePool,
    pub(super) funding: funding::Journal,
    _exclusive: File,
}

impl Identity {
    fn location(&self, store: &Store) -> Result<PathBuf> {
        ensure!(
            [&self.exchange, &self.account, &self.workspace]
                .into_iter()
                .all(|s| path_id(s))
                && matches!(self.environment.as_str(), "paper" | "recorded"),
            "无效的模拟账户、工作区或交易所代码"
        );
        Ok(store
            .root
            .join("execution")
            .join(&self.exchange)
            .join(&self.environment)
            .join(&self.account))
    }
}

// Replay keeps legacy second keys. Following starts after the immutable
// prefix and uses millisecond keys. The low bit orders a new trade after a
// close at the same instant. Bar and receipt timestamps stay in seconds.
fn decision_key(bar: &Bar, step: &Step, streaming: bool) -> i64 {
    if !streaming {
        return bar.ts;
    }
    match step.observed_ms {
        Some(ms) => ms * 2 + 1,
        None => bar.ts * 2000,
    }
}

impl Ledger {
    pub async fn open(store: &Store, key: &Identity) -> Result<Self> {
        let _guard = store.write_guard()?;
        let dir = key.location(store)?;
        fs::create_dir_all(&dir)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(".trader.lock"))?;
        fs2::FileExt::try_lock_exclusive(&file).context("此交易所、环境、账户已有活动执行端")?;
        // The per-account file lock serializes opens across processes. Check
        // ownership before touching the journal, without holding the shared
        // app database's writer slot during connection and migration.
        let owner: Option<(String, String)> = sqlx::query_as(
            "SELECT workspace,symbol FROM execution_accounts
            WHERE exchange=? AND environment=? AND account=?",
        )
        .bind(&key.exchange)
        .bind(&key.environment)
        .bind(&key.account)
        .fetch_optional(&store.app)
        .await?;
        if let Some((workspace, symbol)) = &owner {
            ensure!(
                *workspace == key.workspace && *symbol == key.symbol,
                "账户已绑定其他工作区或合约"
            );
        }
        let db = connect(&dir.join("ledger.sqlite3"), 1).await?;
        sqlx::migrate!("migrations/ledger").run(&db).await?;
        let archived: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM machine
            WHERE json_extract(state,'$.audit_only')=1)",
        )
        .fetch_one(&db)
        .await?;
        ensure!(
            !archived,
            "此账本来自汇总备份，仅供查询与对账。请使用新的执行账本"
        );

        // No journal format change. A partial index avoids scanning a million
        // empty decisions every time the operator refreshes a quiet strategy.
        sqlx::query("CREATE INDEX IF NOT EXISTS desk_activity ON decisions(ts DESC)
             WHERE json_extract(step,'$.signal') IS NOT NULL OR json_array_length(step,'$.fills')>0 OR json_array_length(step,'$.orders')>0")
            .execute(&db).await?;
        // Publish a new account only when readers can open the complete
        // journal. A competing registration must fail, never replace its owner.
        if owner.is_none() {
            let mut tx = store.app.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query("INSERT OR IGNORE INTO workspaces(id) VALUES(?)")
                .bind(&key.workspace)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO execution_accounts(exchange,environment,account,workspace,symbol)
                 VALUES(?,?,?,?,?)",
            )
            .bind(&key.exchange)
            .bind(&key.environment)
            .bind(&key.account)
            .bind(&key.workspace)
            .bind(&key.symbol)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        let funding = funding::Journal::load(&db).await?;
        Ok(Self {
            db,
            funding,
            _exclusive: file,
        })
    }

    pub async fn previous(&self) -> Result<Option<Persisted>> {
        Ok(sqlx::query_as(
            "SELECT scope,state,history,events,paused_at FROM machine WHERE singleton=1",
        )
        .fetch_optional(&self.db)
        .await?)
    }

    pub async fn commit(
        &self,
        image: &Persisted,
        view: &View,
        decisions: &[(Bar, Step, Vec<ExternalFill>)],
    ) -> Result<()> {
        self.save(image, view, decisions, false).await
    }

    pub(super) async fn stream(
        &self,
        image: &Persisted,
        view: &View,
        decisions: &[(Bar, Step, Vec<ExternalFill>)],
    ) -> Result<()> {
        self.save(image, view, decisions, true).await
    }

    async fn save(
        &self,
        image: &Persisted,
        view: &View,
        decisions: &[(Bar, Step, Vec<ExternalFill>)],
        streaming: bool,
    ) -> Result<()> {
        let row = Image {
            scope: &image.scope,
            state: to_string(&LedgerImage {
                engine: &image.state,
                shadow_confirmation: Confirmation::default(),
            })?,
            history: &image.history,
            events: &image.events,
            paused_at: image.paused_at,
            pending: image
                .state
                .account
                .orders()
                .map(|o| (o.id as i64, o.filled == 0))
                .collect(),
        };
        self.save_image(row, view, decisions, streaming, |_, b, s| {
            decision_key(b, s, streaming)
        })
        .await
    }

    async fn save_image(
        &self,
        image: Image<'_>,
        view: &View,
        decisions: &[(Bar, Step, Vec<ExternalFill>)],
        streaming: bool,
        key: impl Fn(usize, &Bar, &Step) -> i64,
    ) -> Result<()> {
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        // A paper batch contains at most 256 input events. Persist every
        // decision, receipt, order change and its final checkpoint atomically.
        if !decisions.is_empty() {
            // Exchange sequences can have many events stamped in the same
            // millisecond. The row key orders the journal only. Never move
            // observed_ms, the exchange timestamp or a receipt timestamp.
            let mut prior: i64 = if streaming {
                sqlx::query_scalar("SELECT coalesce(max(ts),0) FROM decisions")
                    .fetch_one(&mut *tx)
                    .await?
            } else {
                0
            };
            let mut keys = Vec::with_capacity(decisions.len());
            let values = decisions
                .iter()
                .enumerate()
                .map(|(i, (bar, step, _))| {
                    let desired = key(i, bar, step);
                    prior = if streaming {
                        desired.max(prior + 1)
                    } else {
                        desired
                    };
                    keys.push(prior);
                    Ok((prior, bar.visible(), to_string(bar)?, to_string(step)?))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut query = QueryBuilder::new("INSERT INTO decisions(ts,visible_at,bar,step) ");
            query.push_values(values, |mut row, (ts, seen, b, s)| {
                row.push_bind(ts).push_bind(seen).push_bind(b).push_bind(s);
            });
            query.build().execute(&mut *tx).await?;
            for (i, (_, step, receipts)) in decisions.iter().enumerate() {
                let key = keys[i];
                save_fills(&mut tx, key, receipts).await?;
                for &id in &step.cancelled {
                    let updated = sqlx::query(
                        "UPDATE intents SET status='cancelled' WHERE id=? AND remaining>0",
                    )
                    .bind(id as i64)
                    .execute(&mut *tx)
                    .await?;
                    ensure!(updated.rows_affected() == 1, "找不到撤单意图");
                }
                for order in &step.orders {
                    sqlx::query("INSERT INTO intents(id,decided,payload,remaining,status) VALUES(?,?,?,?,'pending')")
                    .bind(order.id as i64).bind(key).bind(to_string(order)?).bind(order.lots)
                    .execute(&mut *tx).await?;
                }
            }
            for (id, unfilled) in image.pending {
                sqlx::query("UPDATE intents SET status=? WHERE id=? AND status='unknown'")
                    .bind(if unfilled { "pending" } else { "partial" })
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
        } else if image.paused_at.is_some() {
            sqlx::query(
                "UPDATE intents SET status='unknown' WHERE status IN ('pending','partial')",
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO machine(singleton,scope,state,view,history,events,paused_at)
              VALUES(1,?,?,?,?,?,?) ON CONFLICT(singleton) DO UPDATE SET
              state=excluded.state,view=excluded.view,history=excluded.history,
              events=excluded.events,paused_at=excluded.paused_at",
        )
        .bind(image.scope)
        .bind(image.state)
        .bind(to_string(view)?)
        .bind(image.history)
        .bind(image.events)
        .bind(image.paused_at)
        .execute(&mut *tx)
        .await?;
        let written = self.funding.write(&mut tx).await?;
        tx.commit().await?;
        self.funding.committed(written);
        if written > 0 {
            funding::notify(&view.key)
        }
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct Persisted {
    pub scope: String,
    #[sqlx(json)]
    pub state: Engine,
    pub history: String,
    pub events: String,
    pub paused_at: Option<i64>,
}

impl Store {
    pub async fn execution_views(&self, access: &Access) -> Result<Vec<View>> {
        let keys = sqlx::query_as::<_, Identity>(
            "SELECT exchange,environment,account,workspace,symbol
            FROM execution_accounts WHERE workspace=? ORDER BY exchange,account",
        )
        .bind(&access.workspace)
        .fetch_all(&self.app)
        .await?;
        let mut views = vec![];
        for key in keys {
            let opts = SqliteConnectOptions::new()
                .filename(key.location(self)?.join("ledger.sqlite3"))
                .read_only(true);
            let mut conn = SqliteConnection::connect_with(&opts).await?;
            let text: Option<String> =
                sqlx::query_scalar("SELECT view FROM machine WHERE singleton=1")
                    .fetch_optional(&mut conn)
                    .await?;
            if let Some(text) = text {
                let view: View = serde_json::from_str(&text)?;
                ensure!(view.key == key, "执行账本归属不匹配");
                views.push(view);
            }
            conn.close().await?;
        }
        Ok(views)
    }
}

impl Store {
    async fn desk_ledger(
        &self,
        a: &Access,
        account: &str,
    ) -> Result<Option<(Identity, SqliteConnection)>> {
        let key = sqlx::query_as::<_, Identity>(
            "SELECT exchange,environment,account,workspace,symbol FROM execution_accounts
            WHERE workspace=? AND environment IN ('paper','recorded') AND account=?",
        )
        .bind(&a.workspace)
        .bind(account)
        .fetch_optional(&self.app)
        .await?;
        let Some(key) = key else { return Ok(None) };
        let opts = SqliteConnectOptions::new()
            .filename(key.location(self)?.join("ledger.sqlite3"))
            .read_only(true);
        Ok(Some((key, SqliteConnection::connect_with(&opts).await?)))
    }

    /// Only non-financial metadata can leave the signed status endpoint.
    pub(crate) async fn funding_status(
        &self,
        a: &Access,
        account: &str,
    ) -> Result<serde_json::Value> {
        let Some((key, mut conn)) = self.desk_ledger(a, account).await? else {
            return Ok(serde_json::Value::Null);
        };
        let mut tx = conn.begin().await?;
        let owner: Option<sqlx::types::Json<View>> =
            sqlx::query_scalar("SELECT view FROM machine WHERE singleton=1")
                .fetch_optional(&mut *tx)
                .await?;
        let Some(sqlx::types::Json(owner)) = owner else {
            return Ok(serde_json::Value::Null);
        };
        ensure!(owner.key == key, "执行账本归属不匹配");
        let status = funding::status(&mut tx).await?;
        tx.commit().await?;
        conn.close().await?;
        Ok(status)
    }

    /// A caller can only open a ledger that the account registry binds to
    /// the authenticated workspace. Pages are bounded and ordered by time.
    pub(crate) async fn desk_activity(
        &self,
        a: &Access,
        account: &str,
        before: Option<i64>,
    ) -> Result<Option<serde_json::Value>> {
        use serde_json::{Value, json};
        let Some((key, mut conn)) = self.desk_ledger(a, account).await? else {
            return Ok(None);
        };
        let mut tx = conn.begin().await?;
        let snapshot: Option<(String, String)> =
            sqlx::query_as("SELECT view,state FROM machine WHERE singleton=1")
                .fetch_optional(&mut *tx)
                .await?;
        let Some((view, state)) = snapshot else {
            return Ok(None);
        };
        let view: View = serde_json::from_str(&view)?;
        ensure!(view.key == key, "模拟记录不属于当前工作区");
        // The trade desk needs only these fields. A layered journal has its
        // own typed state and must never deserialize as a bar engine.
        #[derive(serde::Deserialize)]
        struct Summary {
            latest: Option<Value>,
            account: Balances,
        }
        #[derive(serde::Deserialize)]
        struct Balances {
            legs: Value,
            stats: Value,
        }
        let state: Summary = serde_json::from_str(&state)?;
        let rows:Vec<(i64,String)>=sqlx::query_as("SELECT ts,step FROM decisions WHERE ts<? AND
            (json_extract(step,'$.signal') IS NOT NULL OR json_array_length(step,'$.fills')>0 OR json_array_length(step,'$.orders')>0)
            ORDER BY ts DESC LIMIT 151").bind(before.unwrap_or(i64::MAX)).fetch_all(&mut *tx).await?;
        let next = (rows.len() > 150).then(|| rows[149].0);
        let mut details = Vec::new();
        for (_, row) in rows.into_iter().take(150) {
            details.push(serde_json::from_str::<Value>(&row)?);
        }
        let latest: Option<String> =
            sqlx::query_scalar("SELECT step FROM decisions ORDER BY ts DESC LIMIT 1")
                .fetch_optional(&mut *tx)
                .await?;
        let mut point = latest
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?
            .map(|r| r["point"].clone());
        let funding = funding::summary(&mut tx).await?;
        // A fee can be posted between two samples or after a stop. Display
        // the corrected cash at the last known mark without inventing a
        // decision, a new market price or a recomputed drawdown history.
        if (!funding["last"].is_null() || !funding["partial"].is_null())
            && let Some(p) = &mut point
            && let (Some(cash), Some(equity)) = (p["cash"].as_f64(), p["equity"].as_f64())
            && (view.cash - cash).abs() > 1e-10
        {
            p["cash"] = json!(view.cash);
            p["equity"] = json!(equity + (view.cash - cash));
            p["drawdown_pct"] = Value::Null;
            p["funding_adjusted"] = json!(true);
        }
        tx.commit().await?;
        conn.close().await?;
        Ok(Some(
            json!({"view":view,"funding":funding,"requirements":state.latest,"legs":state.account.legs,"stats":state.account.stats,"point":point,"steps":details,"next":next}),
        ))
    }
}
