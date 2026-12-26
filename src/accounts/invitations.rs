//! Registration and invitation consumption share the account transaction.
//! A deployment can require invitations even if an old backup is restored.
use super::{Principal, digest};
use crate::storage::Store;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Registration {
    pub locked: bool,
    pub bootstrap: Option<PathBuf>,
}
impl Registration {
    pub fn configured() -> Self {
        let bootstrap = std::env::var_os("QUANTXZEMO_BOOTSTRAP_INVITE_FILE").map(PathBuf::from);
        let locked = bootstrap.is_some()
            || std::env::var_os("QUANTXZEMO_REQUIRE_INVITE").is_some_and(|s| s != "0");
        Self { locked, bootstrap }
    }
    pub async fn required(&self, db: &Store) -> Result<bool> {
        Ok(self.locked
            || sqlx::query_scalar::<_, bool>("SELECT required FROM registration_policy WHERE id=1")
                .fetch_one(&db.auth)
                .await?)
    }
    fn first_code(&self, code: &str) -> Option<bool> {
        let path = self.bootstrap.as_ref()?;
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file()
            || meta.len() > 128
            || meta.modified().ok()?.elapsed().ok()? >= Duration::from_secs(86400)
        {
            return None;
        }
        let secret = std::fs::read_to_string(path).ok()?;
        let secret = secret.trim();
        Some(secret.len() >= 16 && digest(secret) == digest(code))
    }
    pub async fn redeem(&self, tx: &mut SqliteConnection, code: &str) -> Result<bool> {
        let first: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM accounts)")
            .fetch_one(&mut *tx)
            .await?;
        let code = code.trim();
        let required = self.locked
            || sqlx::query_scalar::<_, bool>("SELECT required FROM registration_policy WHERE id=1")
                .fetch_one(&mut *tx)
                .await?;
        if first {
            if required {
                ensure!(
                    self.first_code(code) == Some(true),
                    "初始邀请码无效或已过期，请联系部署管理员"
                );
            } else {
                ensure!(code.is_empty(), "该邀请码无效或已失效");
            }
            return Ok(true);
        }
        if !required && code.is_empty() {
            return Ok(false);
        }
        ensure!(!code.is_empty(), "请输入管理员提供的邀请码");
        let role: Option<String> = sqlx::query_scalar(
            "UPDATE invitations SET redeemed=redeemed+1
             WHERE digest=? AND revoked IS NULL AND expires>unixepoch() AND redeemed<quota
             RETURNING role",
        )
        .bind(digest(code))
        .fetch_optional(tx)
        .await?;
        match role.as_deref() {
            Some("admin") => Ok(true),
            Some("member") => Ok(false),
            _ => anyhow::bail!("邀请码无效、已过期或名额已用完"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Create {
    pub code: String,
    pub role: String,
    pub days: u32,
    pub quota: u32,
}
#[derive(sqlx::FromRow, Serialize)]
struct Invitation {
    id: String,
    suffix: String,
    issuer: String,
    role: String,
    redeemed: u32,
    quota: u32,
    created: i64,
    expires: i64,
    state: String,
}

impl Principal {
    pub fn can_invite(&self) -> bool {
        self.admin && self.access.can_write() && self.home == self.access.workspace
    }
}

impl Store {
    pub(crate) async fn invitations(&self, policy: &Registration) -> Result<Value> {
        let rows = sqlx::query_as::<_,Invitation>(
            "SELECT i.id,i.suffix,a.username AS issuer,i.role,i.redeemed,i.quota,i.created,i.expires,
                CASE WHEN i.revoked IS NOT NULL THEN 'revoked' WHEN i.redeemed>=i.quota THEN 'used'
                     WHEN i.expires<=unixepoch() THEN 'expired' ELSE 'active' END AS state
             FROM invitations i JOIN accounts a ON a.workspace=i.issuer
             ORDER BY state='active' DESC, i.created DESC, i.id LIMIT 200"
        ).fetch_all(&self.auth).await?;
        Ok(json!({"required":policy.required(self).await?,"locked":policy.locked,"items":rows}))
    }

    pub(crate) async fn issue_invitation(&self, user: &Principal, input: Create) -> Result<Value> {
        ensure!(user.can_invite(), "仅管理员可创建邀请");
        let code = input.code.trim();
        let code = if code.is_empty() {
            format!("QX-{}", &Uuid::new_v4().simple().to_string()[..20])
        } else {
            code.to_owned()
        };
        let admin = input.role == "admin";
        let len = code.chars().count();
        ensure!(
            matches!(input.role.as_str(), "member" | "admin"),
            "无效账号类型"
        );
        ensure!(
            (8..=48).contains(&len)
                && code
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')),
            "邀请码须为 8 至 48 个文字、数字、短横线或下划线"
        );
        ensure!(
            (1..=30).contains(&input.days) && (1..=100).contains(&input.quota),
            "有效期为 1 至 30 天，名额为 1 至 100 人"
        );
        ensure!(
            !admin || (len >= 12 && input.quota == 1),
            "管理员邀请须至少 12 个字符且仅可使用一次"
        );
        let id = Uuid::new_v4().simple().to_string();
        let suffix = code.chars().skip(len - 4).collect::<String>();
        let _guard = self.write_guard()?;
        let mut tx = self.auth.begin_with("BEGIN IMMEDIATE").await?;
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM invitations WHERE revoked IS NULL AND redeemed<quota AND expires>unixepoch()")
            .fetch_one(&mut *tx).await?;
        ensure!(
            count < 100,
            "生效中的邀请已达 100 个，请先撤销不再使用的邀请"
        );
        let result = sqlx::query(
            "INSERT INTO invitations(id,digest,suffix,issuer,role,quota,expires)
            VALUES(?,?,?,?,?,?,unixepoch()+?) ON CONFLICT(digest) DO NOTHING",
        )
        .bind(&id)
        .bind(digest(&code))
        .bind(suffix)
        .bind(&user.home)
        .bind(input.role)
        .bind(input.quota)
        .bind(input.days * 86400)
        .execute(&mut *tx)
        .await?;
        ensure!(
            result.rows_affected() == 1,
            "此邀请码已使用过，请换一个新码"
        );
        tx.commit().await?;
        Ok(json!({"id":id,"code":code}))
    }

    pub(crate) async fn revoke_invitation(&self, id: &str) -> Result<()> {
        let _guard = self.write_guard()?;
        let changed=sqlx::query("UPDATE invitations SET revoked=unixepoch() WHERE id=? AND revoked IS NULL AND redeemed<quota AND expires>unixepoch()")
            .bind(id).execute(&self.auth).await?;
        ensure!(changed.rows_affected() == 1, "邀请已失效，请刷新列表");
        Ok(())
    }
    pub(crate) async fn registration_mode(
        &self,
        policy: &Registration,
        required: bool,
    ) -> Result<()> {
        ensure!(!policy.locked, "本部署已强制使用邀请码");
        let _guard = self.write_guard()?;
        sqlx::query("UPDATE registration_policy SET required=? WHERE id=1")
            .bind(required)
            .execute(&self.auth)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn locked_servers_require_a_single_bootstrap_and_honour_revocation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let file = dir.path().join("setup-key");
        let policy = Registration {
            locked: true,
            bootstrap: Some(file.clone()),
        };
        let secret = Uuid::new_v4().simple().to_string();
        let pwd = || "testing-only-password".to_owned();
        assert!(
            db.register("first", pwd(), false, &policy, "")
                .await
                .is_err()
        );
        std::fs::write(&file, &secret)?;
        let raw = db
            .register("first", pwd(), false, &policy, &secret)
            .await?
            .unwrap();
        let admin = db.session(&raw).await?.unwrap();
        assert!(admin.can_invite());
        assert!(
            db.register("again", pwd(), false, &policy, &secret)
                .await
                .is_err()
        );
        assert!(db.registration_mode(&policy, false).await.is_err());
        let create = || Create {
            code: String::new(),
            role: "member".into(),
            quota: 2,
            days: 1,
        };
        let invite = db.issue_invitation(&admin, create()).await?;
        let id = invite["id"].as_str().unwrap();
        let code = invite["code"].as_str().unwrap();
        db.revoke_invitation(id).await?;
        assert!(
            db.register("someone", pwd(), false, &policy, code)
                .await
                .is_err()
        );
        let exp = db.issue_invitation(&admin, create()).await?;
        sqlx::query("UPDATE invitations SET expires=unixepoch() WHERE id=?")
            .bind(exp["id"].as_str().unwrap())
            .execute(&db.auth)
            .await?;
        assert!(
            db.register(
                "someone",
                pwd(),
                false,
                &policy,
                exp["code"].as_str().unwrap()
            )
            .await
            .is_err()
        );
        db.set_viewer(&admin.home, "first", true)
            .await
            .expect_err("self sharing");
        Ok(())
    }
}
