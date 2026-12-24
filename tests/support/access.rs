use quantxzemo::{storage::Store, workspace::Access};

/// Storage-only tests create a workspace without emulating an HTTP login.
pub async fn user(store: &Store, id: &str, viewer: bool) -> Access {
    sqlx::query("INSERT OR IGNORE INTO workspaces(id) VALUES(?)")
        .bind(id)
        .execute(&store.app)
        .await
        .unwrap();
    Access {
        workspace: id.into(),
        role: if viewer { "viewer" } else { "editor" }.into(),
    }
}
