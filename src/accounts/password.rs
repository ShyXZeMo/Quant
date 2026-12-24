//! Slow work stays off the asynchronous executor. Two simultaneous hashes fit
//! the small deployment target, including while a research job is running.
use anyhow::{Result, ensure};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use rand_core::OsRng;
use tokio::sync::Semaphore;
use unicode_normalization::UnicodeNormalization;

static SLOTS: Semaphore = Semaphore::const_new(2);

async fn slot() -> Result<tokio::sync::SemaphorePermit<'static>> {
    let permit = tokio::time::timeout(std::time::Duration::from_secs(10), SLOTS.acquire())
        .await
        .map_err(|_| anyhow::anyhow!("账号服务繁忙，请稍后重试"))??;
    Ok(permit)
}

pub(super) fn name(raw: &str) -> Result<(String, String)> {
    let normalized: String = raw.trim().nfkc().collect();
    ensure!(
        (1..=48).contains(&normalized.chars().count())
            && normalized
                .chars()
                .all(|c| c.is_alphanumeric() || "._-".contains(c)),
        "用户名可使用 1–48 个中文、字母、数字、点、下划线或短横线"
    );
    let canonical = normalized.to_lowercase();
    Ok((normalized, canonical))
}

fn check_length(password: &str) -> Result<()> {
    ensure!(
        (8..=128).contains(&password.chars().count()) && !password.trim().is_empty(),
        "密码须为 8–128 个字符，不能全部为空格"
    );
    Ok(())
}

pub(super) async fn hash(password: String) -> Result<String> {
    check_length(&password)?;
    let permit = slot().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let salt = SaltString::generate(&mut OsRng);
        Ok(Argon2::default()
            .hash_password(password.as_bytes(), &salt)?
            .to_string())
    })
    .await?
}

pub(super) async fn verify(password: String, verifier: Option<String>) -> Result<bool> {
    if check_length(&password).is_err() {
        return Ok(false);
    }
    let Some(verifier) = verifier else {
        // An absent account must still incur the password work factor.
        hash(password).await?;
        return Ok(false);
    };
    let permit = slot().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let parsed = PasswordHash::new(&verifier)?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await?
}
