//! A direct call proves possession of the live binding key. The one-use
//! challenge binds both the original arguments and the resolved account state.
//! The connector handles this exchange internally, outside model arguments.
use super::{Context, Grant, device::Scope};
use crate::domain::fingerprint;
use anyhow::{Context as _, Result, ensure};
use axum::http::request::Parts;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{ED25519, UnparsedPublicKey};
use rmcp::{RoleServer, model::CallToolRequestParams, service::RequestContext};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(30);
struct Pending {
    started: Instant,
    owner: String,
    binding: String,
}
#[derive(Default)]
pub(super) struct Prompts(Mutex<HashMap<String, Pending>>);
impl Prompts {
    fn issue(&self, owner: &str, binding: String) -> Result<String> {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, item| item.started.elapsed() < TTL);
        // One noisy client cannot fill another workspace's challenge budget.
        ensure!(
            entries.len() < 4096 && entries.values().filter(|p| p.owner == owner).count() < 16,
            "待签名的实盘请求过多，请稍后重试"
        );
        let key = uuid::Uuid::new_v4().simple().to_string();
        entries.insert(
            key.clone(),
            Pending {
                started: Instant::now(),
                owner: owner.to_owned(),
                binding,
            },
        );
        Ok(key)
    }
    fn consume(&self, key: &str, binding: &str) -> Result<()> {
        let entry = self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        ensure!(
            entry.is_some_and(|item| item.started.elapsed() < TTL && item.binding == binding),
            "签名请求已失效、已使用或参数发生变化，未执行"
        );
        Ok(())
    }
}

pub(super) struct Interaction<'a> {
    pub client: &'a RequestContext<RoleServer>,
    pub request: &'a CallToolRequestParams,
    pub prompts: &'a Prompts,
    pub args_hash: String,
}
const VERSION: &str = "QuantXZeMo/mcp/direct/v1";
pub(super) fn direct_client(client: &RequestContext<RoleServer>) -> bool {
    client
        .extensions
        .get::<Parts>()
        .and_then(|p| p.headers.get("x-qx-execution"))
        .is_some_and(|h| h.as_bytes() == b"direct-v1")
}

// Deployment policy can reduce a binding's access. It can never upgrade
// an unsigned client, a read-only grant or a shared workspace.
pub(super) fn deployment_allows_live() -> bool {
    match std::env::var("QUANTXZEMO_AGENT_LIVE") {
        Err(std::env::VarError::NotPresent) => true,
        Ok(value) => value == "1",
        _ => false,
    }
}

pub(super) fn enabled(ctx: &Context<'_>) -> bool {
    deployment_allows_live() && bound(ctx)
}

// Existing clients use this as proof of a signed pairing. Temporarily
// disabling live tools must not cause them to revoke a valid binding.
pub(super) fn bound(ctx: &Context<'_>) -> bool {
    ctx.grant.scope == Scope::Confirm
        && !ctx.grant.remote.shared(ctx.grant)
        && ctx.grant.remote.public_key.is_some()
        && ctx.request.is_some_and(|r| direct_client(r.client))
}
impl<'a> Interaction<'a> {
    pub(super) fn new(
        client: &'a RequestContext<RoleServer>,
        request: &'a CallToolRequestParams,
        prompts: &'a Prompts,
        input: &serde_json::Value,
    ) -> Result<Self> {
        let args_hash = if matches!(request.name.as_ref(), "live_start" | "live_stop") {
            fingerprint(input)?
        } else {
            String::new()
        };
        Ok(Self {
            client,
            request,
            prompts,
            args_hash,
        })
    }
    fn proof(&self, grant: &Grant, message: &str) -> Result<Option<Value>> {
        ensure!(
            self.request.request_state.is_none() && self.request.input_responses.is_none(),
            "实盘指令不接受交互确认字段"
        );
        let identity = &grant.remote;
        let headers = &self
            .client
            .extensions
            .get::<Parts>()
            .context("缺少插件请求")?
            .headers;
        ensure!(
            headers
                .get("x-qx-revision")
                .is_some_and(|v| v.as_bytes() == identity.revision.to_string().as_bytes()),
            "插件授权已变化，请先核对工作区"
        );
        let binding = fingerprint(&(
            VERSION,
            &grant.id,
            identity.revision,
            self.client.meta.get("threadId"),
            &self.request.name,
            &self.args_hash,
            message,
        ))?;
        let Some(proof) = headers.get("x-qx-proof") else {
            let nonce = self.prompts.issue(&grant.id, binding)?;
            return Ok(Some(
                json!({"protocol":VERSION,"nonce":nonce,"statement":message}),
            ));
        };
        let (key, signature) = proof
            .to_str()
            .ok()
            .and_then(|s| s.split_once('.'))
            .context("插件凭证无效")?;
        self.prompts.consume(key, &binding)?;
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .context("实盘签名格式错误")?;
        let payload = format!(
            "{VERSION}\n{}\n{}\n{key}\n{message}",
            identity.live_origin(),
            self.request.name
        );
        let public = identity.public_key.as_ref().context("缺少插件实盘公钥")?;
        UnparsedPublicKey::new(&ED25519, public)
            .verify(payload.as_bytes(), &signature)
            .map_err(|_| anyhow::anyhow!("实盘签名不属于当前绑定或参数已变更"))?;
        Ok(None)
    }
}

pub(super) async fn authorize(ctx: &Context<'_>, message: String) -> Result<Option<Value>> {
    ensure!(enabled(ctx), "请使用已绑定本人实盘权限的新版插件");
    let exchange = ctx.request.context("缺少插件请求")?;
    let identity = &ctx.grant.remote;
    let actor: String = identity
        .profile_actor()
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(48)
        .collect();
    let message = format!(
        "{} · {} · 连接 {}\n{message}",
        identity.live_origin(),
        actor,
        super::remote::code(&ctx.grant.id)
    );
    ensure!(!exchange.client.ct.is_cancelled(), "请求已取消");
    if let Some(challenge) = exchange.proof(ctx.grant, &message)? {
        return Ok(Some(challenge));
    }
    ctx.grant.current(ctx.db).await?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_connection_cannot_block_others() -> Result<()> {
        let p = Prompts::default();
        for _ in 0..16 {
            p.issue("a", "same".into())?;
        }
        assert!(p.issue("a", "same".into()).is_err());
        let key = p.issue("b", "other".into())?;
        p.consume(&key, "other")
    }
    #[test]
    fn nonce_is_single_use_and_bound_even_if_attempt_fails() -> Result<()> {
        let p = Prompts::default();
        let key = p.issue("grant", "exact".to_owned())?;
        assert!(p.consume(&key, "different").is_err());
        assert!(p.consume(&key, "exact").is_err());
        let key = p.issue("grant", "exact".to_owned())?;
        p.consume(&key, "exact")?;
        assert!(p.consume(&key, "exact").is_err());
        let key = p.issue("grant", "expired".into())?;
        p.0.lock().unwrap().get_mut(&key).unwrap().started = Instant::now() - TTL;
        assert!(p.consume(&key, "expired").is_err());
        Ok(())
    }
}
