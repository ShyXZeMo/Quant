//! Single request and reply over a private supervisor socket. The request
//! has no path, URL or command. A supervisor rechecks the signed release.
use serde::{Deserialize, Serialize};

#[cfg(any(unix, test))]
pub const LIMIT: u64 = 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status,
    Install {
        id: String,
        version: String,
        digest: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Verify,
    Download,
    Backup,
    Restart,
    Healthy,
    Blocked,
    Changed,
    Failed,
    Restored,
}
impl Phase {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Verify | Self::Download | Self::Backup | Self::Restart
        )
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub id: String,
    pub version: String,
    pub phase: Phase,
}
