//! A checked workspace is the only identity seen by research and execution.
use crate::domain::valid_id;
use serde::Serialize;
use sqlx::FromRow;

#[derive(Clone, Debug, Serialize, FromRow)]
pub struct Access {
    pub workspace: String,
    pub role: String,
}

impl Access {
    pub fn can_write(&self) -> bool {
        self.role == "editor"
    }
}

/// Avoid case aliases and Windows device names in paths shared across platforms.
pub fn path_id(id: &str) -> bool {
    valid_id(id)
        && !id.bytes().any(|b| b.is_ascii_uppercase())
        && !matches!(id, "con" | "prn" | "aux" | "nul")
        && !(id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}
