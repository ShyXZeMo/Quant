//! SQLite pools are scoped by function. Account backups are opt-in and exclude live sessions.
use anyhow::{Context, Result, ensure};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone)]
pub struct Store {
    pub root: Arc<PathBuf>,
    pub app: SqlitePool,
    pub market: SqlitePool,
    pub(crate) auth: SqlitePool,
}

pub async fn connect(path: &Path, connections: u32) -> Result<SqlitePool> {
    pool(path, connections, true).await
}
async fn pool(path: &Path, connections: u32, create: bool) -> Result<SqlitePool> {
    let parent = path.parent().context("数据库目录无效")?;
    if create {
        fs::create_dir_all(parent)?;
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(create)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .busy_timeout(Duration::from_secs(10))
        .pragma("cache_size", "-4096")
        .pragma("trusted_schema", "OFF");
    Ok(SqlitePoolOptions::new()
        .max_connections(connections)
        .connect_with(opts)
        .await?)
}

pub fn lock(root: &Path, exclusive: bool) -> Result<File> {
    fs::create_dir_all(root)?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(".write.lock"))?;
    if exclusive {
        fs2::FileExt::try_lock_exclusive(&f)
    } else {
        fs2::FileExt::try_lock_shared(&f)
    }
    .context("数据目录正在写入或备份，请稍后重试")?;
    Ok(f)
}

/// Preserve legacy report references, dispatch IDs and foreign keys while
/// allowing an execution task to point at an independent frozen strategy.
/// Renaming both sides keeps foreign-key enforcement on for the entire upgrade.
async fn workbench(app: &SqlitePool) -> Result<()> {
    const SCHEMA: &str = include_str!("../../migrations/desk/workbench.sql");
    let mut tx = app.begin_with("BEGIN IMMEDIATE").await?;
    let import_reviews = !super::upgrade::has_reviews(&mut tx).await?;
    let legacy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('desk_tasks')) AND NOT EXISTS(SELECT 1 FROM pragma_table_info('desk_tasks') WHERE name='direct_id')")
        .fetch_one(&mut *tx).await?;
    if legacy {
        sqlx::raw_sql(
            "ALTER TABLE desk_dispatch RENAME TO desk_previous_dispatch;
            ALTER TABLE desk_tasks RENAME TO desk_previous_tasks;",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::raw_sql(SCHEMA).execute(&mut *tx).await?;
        sqlx::raw_sql("INSERT INTO desk_tasks(id,job_id,workspace,account_id,symbol,generation,state,follow,touched,error,remote)
            SELECT id,job_id,workspace,account_id,symbol,generation,state,follow,touched,error,remote FROM desk_previous_tasks;
            INSERT INTO desk_dispatch(task_id,sequence,client_id,state,request,response,created)
            SELECT task_id,sequence,client_id,state,request,response,created FROM desk_previous_dispatch;
            DROP TABLE desk_previous_dispatch;
            DROP TABLE desk_previous_tasks;").execute(&mut *tx).await?;
    }
    // The original index names become available after dropping the old tables.
    sqlx::raw_sql(SCHEMA).execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../migrations/desk/summary_jobs.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("../../migrations/desk/feeds.sql"))
        .execute(&mut *tx)
        .await?;
    let has_feed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('desk_tasks') WHERE name='feed_state')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !has_feed {
        sqlx::query("ALTER TABLE desk_tasks ADD COLUMN feed_state TEXT")
            .execute(&mut *tx)
            .await?;
    }
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('desk_tasks') WHERE name='recovery')",
    )
    .fetch_one(&mut *tx)
    .await?
    {
        sqlx::query("ALTER TABLE desk_tasks ADD COLUMN recovery TEXT")
            .execute(&mut *tx)
            .await?;
    }
    // Legacy and unclassified exchange tasks retain the exclusive lease.
    // Install the new guard before releasing the same migration transaction.
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('desk_tasks') WHERE name='isolation')",
    )
    .fetch_one(&mut *tx)
    .await?
    {
        sqlx::query(
            "ALTER TABLE desk_tasks ADD COLUMN isolation TEXT
            CHECK (isolation IS NULL OR (remote=1 AND json_valid(isolation)
              AND coalesce(json_extract(isolation,'$.mode') IN ('single','dual'),0)
              AND json_type(isolation,'$.budget') IN ('integer','real')
              AND coalesce(json_extract(isolation,'$.budget') > 0,0)))",
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::raw_sql(include_str!("../../migrations/desk/isolated.sql"))
        .execute(&mut *tx)
        .await?;
    if import_reviews {
        let sql = format!(
            "INSERT INTO desk_reviewed_receipts {}",
            super::upgrade::LEGACY
        );
        sqlx::query(&sql).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

impl Store {
    pub async fn open(root: &Path) -> Result<Self> {
        let _guard = lock(root, false)?;
        let root = Arc::new(fs::canonicalize(root)?);
        let app = connect(&root.join("app.sqlite3"), 4).await?;
        let market = connect(&root.join("market.sqlite3"), 2).await?;
        sqlx::migrate!("migrations/app").run(&app).await?;
        workbench(&app).await?;
        sqlx::migrate!("migrations/market").run(&market).await?;
        sqlx::raw_sql(include_str!("../../migrations/desk/news.sql"))
            .execute(&market)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/desk/observations.sql"))
            .execute(&market)
            .await?;
        let auth = connect(&root.join("auth/accounts.sqlite3"), 2).await?;
        sqlx::migrate!("migrations/auth").run(&auth).await?;
        sqlx::raw_sql(include_str!("../../migrations/desk/invitations.sql"))
            .execute(&auth)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/desk/agent.sql"))
            .execute(&auth)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/desk/remote.sql"))
            .execute(&auth)
            .await?;
        let db = Self {
            root,
            app,
            market,
            auth,
        };
        // Retire launcher and installation credentials also on a downgrade.
        // mcp_grants, mcp_live_keys and plugin refresh credentials are separate.
        for table in ["ai_device", "ai_clients", "ai_requests"] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
            )
            .bind(table)
            .fetch_one(&db.auth)
            .await?;
            if !exists {
                continue;
            }
            if table == "ai_requests" {
                sqlx::query("DELETE FROM ai_requests")
                    .execute(&db.auth)
                    .await?;
                continue;
            }
            let ids: Vec<String> = sqlx::query_scalar(&format!("DELETE FROM {table} RETURNING id"))
                .fetch_all(&db.auth)
                .await?;
            for id in ids {
                let _ = super::vault::DeviceKey::new(&db, &id).and_then(|k| k.forget());
            }
        }
        Ok(db)
    }

    pub fn write_guard(&self) -> Result<File> {
        lock(&self.root, false)
    }
    /// A snapshot may briefly hold the exclusive lock. Keep the execution
    /// process alive and retry before acknowledging the next decision.
    pub(crate) async fn execution_guard(&self) -> Result<File> {
        let start = std::time::Instant::now();
        loop {
            match self.write_guard() {
                Ok(lock) => return Ok(lock),
                Err(e)
                    if start.elapsed() < Duration::from_secs(60)
                        && e.downcast_ref::<std::io::Error>().is_some_and(|err| {
                            err.kind() == std::io::ErrorKind::WouldBlock
                                || err.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                        }) =>
                {
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn public_archives(&self) -> PathBuf {
        self.root.join("market/parquet")
    }
    pub fn workspace(&self, id: &str) -> PathBuf {
        self.root.join("workspaces").join(id)
    }
    pub fn runs(&self, id: &str) -> PathBuf {
        self.workspace(id).join("runs")
    }
    pub fn archive_root(&self, workspace: &str, archive: Option<&str>) -> Result<PathBuf> {
        let private = self.workspace(workspace).join("inputs");
        if let Some(id) = archive {
            ensure!(
                id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
                "无效行情版本"
            );
            if private.join(id).is_dir() {
                return Ok(private);
            }
        }
        Ok(self.public_archives())
    }
}
