//! A person signs into one workspace. Each workspace can own many independent
//! exchange accounts. Credentials are never sent back in a response.
use crate::{
    domain::valid_name,
    exchange::{credentials::Credentials, venue::Venue},
    storage::{Store, vault::Vault},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};
use uuid::Uuid;

#[derive(FromRow, Serialize, Clone)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub exchange: String,
    pub environment: String,
    pub revision: i64,
    pub created: i64,
    #[serde(skip)]
    pub(crate) credential_ref: Option<String>,
    #[serde(skip)]
    pub(crate) verified_id: Option<String>,
    pub snapshot: Option<sqlx::types::Json<serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub id: Option<String>,
    pub revision: Option<i64>,
    pub label: String,
    pub exchange: Venue,
    pub environment: String,
    pub credentials: Option<Credentials>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub id: String,
    pub revision: i64,
}

pub(crate) fn uid() -> String {
    Uuid::new_v4().simple().to_string()
}

impl Account {
    pub(crate) async fn find(conn: &mut SqliteConnection, a: &Access, id: &str) -> Result<Self> {
        sqlx::query_as("SELECT * FROM desk_accounts WHERE workspace=? AND id=? AND retired=0")
            .bind(&a.workspace)
            .bind(id)
            .fetch_optional(conn)
            .await?
            .context("当前工作区未绑定该账户")
    }

    pub(crate) fn unlock(&self, db: &Store, a: &Access) -> Result<Credentials> {
        ensure!(
            a.can_write() && !db.root.join("TRADING_DISABLED").try_exists()?,
            "恢复的备份或只读工作区不能访问交易所账户"
        );
        let r = self
            .credential_ref
            .as_deref()
            .context("该账户未绑定交易所 API")?;
        let secret = Vault::new(db, &a.workspace, &self.id, r)?.load()?;
        secret.validate(self.exchange.parse()?)?;
        Ok(secret)
    }
}

pub async fn list(db: &Store, a: &Access) -> Result<Vec<Account>> {
    let mut rows = sqlx::query_as::<_, Account>(
        "SELECT * FROM desk_accounts WHERE workspace=? AND retired=0 ORDER BY created,rowid",
    )
    .bind(&a.workspace)
    .fetch_all(&db.app)
    .await?;
    if !a.can_write() || db.root.join("TRADING_DISABLED").try_exists()? {
        for row in &mut rows {
            row.snapshot = None;
        }
    }
    Ok(rows)
}
async fn idle(c: &mut SqliteConnection, a: &Access, id: &str) -> Result<()> {
    let occupied:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM desk_tasks WHERE account_id=? AND workspace=? AND state IN ('starting','running','reconcile'))")
       .bind(id).bind(&a.workspace).fetch_one(c).await?;
    ensure!(!occupied, "账户仍有运行中或待对账的任务，请先处理任务");
    Ok(())
}

pub(crate) async fn default_paper(
    c: &mut SqliteConnection,
    a: &Access,
    exchange: &str,
) -> Result<Account> {
    let platform: Venue = exchange.parse()?;
    let label = "默认模拟";
    sqlx::query("INSERT OR IGNORE INTO desk_accounts(id,workspace,exchange,environment,label) VALUES(?,?,?,'paper',?)")
        .bind(uid()).bind(&a.workspace).bind(platform.id()).bind(label).execute(&mut *c).await?;
    Ok(sqlx::query_as("SELECT * FROM desk_accounts WHERE workspace=? AND exchange=? AND environment='paper' AND label=? AND retired=0")
        .bind(&a.workspace).bind(exchange).bind(label).fetch_one(c).await?)
}

pub async fn save(db: &Store, a: &Access, input: Edit) -> Result<Account> {
    ensure!(a.can_write(), "工作区只读");
    let _guard = db.write_guard()?;
    let label = input.label.trim();
    ensure!(
        valid_name(label) && label.chars().count() <= 36,
        "账户备注须为 1 至 36 个可见字符"
    );
    let exchange = input.exchange.id();
    let environment = input.environment.as_str();
    ensure!(
        matches!(environment, "paper" | "demo" | "live"),
        "交易环境无效"
    );
    if let Some(credentials) = input.credentials.as_ref() {
        ensure!(environment != "paper", "本地模拟不使用 API 凭据");
        credentials.validate(input.exchange)?;
    }
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let replacing = input.credentials.is_some();
    let previous = if let Some(id) = input.id.as_deref() {
        let old = Account::find(&mut tx, a, id).await?;
        ensure!(
            Some(old.revision) == input.revision,
            "账户已更新，请重新打开"
        );
        ensure!(
            old.exchange == exchange && old.environment == environment,
            "平台和环境不可更改，请添加账户"
        );
        if replacing || old.environment != "paper" {
            idle(&mut tx, a, id).await?;
        }
        Some(old)
    } else {
        ensure!(
            environment == "paper" || replacing,
            "请填写 API Key 和 Secret"
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM desk_accounts WHERE workspace=? AND retired=0",
        )
        .bind(&a.workspace)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(count < 100, "当前工作区已绑定 100 个账户");
        None
    };
    let id = input.id.unwrap_or_else(uid);
    let reference = if replacing { Some(uid()) } else { None };
    let result=sqlx::query("INSERT INTO desk_accounts(id,workspace,exchange,environment,label,credential_ref) VALUES(?,?,?,?,?,?)
      ON CONFLICT(id) DO UPDATE SET label=excluded.label,revision=revision+1,
        credential_ref=COALESCE(excluded.credential_ref,credential_ref),
        verified_id=CASE WHEN excluded.credential_ref IS NULL THEN verified_id END,
        snapshot=CASE WHEN excluded.credential_ref IS NULL THEN snapshot END
      WHERE workspace=excluded.workspace AND retired=0")
      .bind(&id).bind(&a.workspace).bind(exchange).bind(environment).bind(label).bind(&reference)
      .execute(&mut *tx).await;
    if matches!(&result,Err(sqlx::Error::Database(e)) if e.is_unique_violation()) {
        anyhow::bail!("此平台和环境已有同名账户");
    }
    ensure!(result?.rows_affected() == 1, "无法保存账户");
    let updated = Account::find(&mut tx, a, &id).await?;
    if let (Some(credentials), Some(reference)) = (input.credentials.as_ref(), &reference) {
        let vault = Vault::new(db, &a.workspace, &id, reference)?;
        vault.save(credentials)?;
        if let Err(e) = tx.commit().await {
            let _ = vault.forget();
            return Err(e.into());
        }
        if let Some(old) = previous.and_then(|v| v.credential_ref) {
            Vault::new(db, &a.workspace, &id, &old)?.forget()?;
        }
    } else {
        tx.commit().await?;
    }
    Ok(updated)
}

pub async fn remove(db: &Store, a: &Access, target: &Target) -> Result<()> {
    ensure!(a.can_write(), "工作区只读");
    let _guard = db.write_guard()?;
    let mut tx = db.app.begin_with("BEGIN IMMEDIATE").await?;
    let old = Account::find(&mut tx, a, &target.id).await?;
    ensure!(old.revision == target.revision, "账户已变化，请刷新");
    idle(&mut tx, a, &old.id).await?;
    sqlx::query("UPDATE desk_accounts SET retired=1,credential_ref=NULL,verified_id=NULL,snapshot=NULL WHERE id=? AND workspace=?")
        .bind(&old.id).bind(&a.workspace).execute(&mut *tx).await?;
    if let Some(r) = &old.credential_ref {
        Vault::new(db, &a.workspace, &old.id, r)?.forget()?;
    }
    tx.commit().await?;
    Ok(())
}
