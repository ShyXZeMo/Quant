//! Secrets are write-only through the API. They have no Debug implementation,
//! and must never be passed as URL parameters, task payloads or report fields.
use super::venue::Venue;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub(crate) key: String,
    pub(crate) secret: String,
    #[serde(default)]
    pub(crate) passphrase: String,
}
impl Credentials {
    pub fn validate(&self, venue: Venue) -> Result<()> {
        let safe =
            |s: &str| (4..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic());
        ensure!(
            safe(&self.key) && safe(&self.secret),
            "API Key 与 Secret 须为有效的可见字符"
        );
        ensure!(
            if venue.needs_passphrase() {
                safe(&self.passphrase)
            } else {
                self.passphrase.is_empty()
            },
            "Bitget 和 OKX 需要 Passphrase，其他平台请留空"
        );
        Ok(())
    }
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.key.zeroize();
        self.secret.zeroize();
        self.passphrase.zeroize();
    }
}
