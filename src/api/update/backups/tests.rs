use super::*;
use crate::storage::{Store, backup};
use std::io::Cursor;

const KEY: &str = "1.2.3-1234567890abcdef1234567890abcdef";

#[test]
fn download_identifiers_are_canonical_release_and_uuid_only() {
    assert_eq!(target(KEY), Some("1.2.3"));
    for bad in [
        "../1.2.3",
        "manual",
        "01.2.3",
        "+1.2.3",
        "1.2.3/../../",
        "C:",
        "1.2.3\\test",
    ] {
        assert!(target(&format!("{bad}-{}", &KEY[6..])).is_none());
    }
    assert!(target(&KEY.to_ascii_uppercase()).is_none());
    assert!(target(&format!("{KEY}/../etc")).is_none());
    assert!(target(&KEY[1..]).is_none());
}

#[tokio::test]
async fn exports_only_verified_snapshot_files_and_round_trips_the_zip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let db = Store::open(&root.join("db")).await?;
    let updates = root.join("updates");
    fs::create_dir(&updates)?;
    let source = updates.join(format!("before-{KEY}"));
    let snapshot = backup::snapshot(&root.join("db"), &source, true).await?;
    fs::write(source.join("private.pem"), "excluded")?;
    fs::write(source.join("data/auth/secret"), "excluded")?;
    fs::create_dir(updates.join("before-manual-123"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&source, updates.join(format!("before-2{KEY}")))?;
    let entries = index(updates.clone())?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, KEY);
    assert_eq!(entries[0].created, snapshot.created);
    assert!(entries[0].bytes > 0);

    let downloads = Downloads {
        root: updates,
        transfer: Arc::default(),
    };
    let guard = downloads.reserve().ok().unwrap();
    assert!(downloads.reserve().is_err());
    let zip = body(Archive::verified(source.clone()).await?, guard);
    let response = axum::body::to_bytes(zip, 32 * 1024 * 1024).await?;
    assert!(downloads.reserve().is_ok());
    let mut archive = zip::ZipArchive::new(Cursor::new(response))?;
    let exported = root.join("exported");
    assert_eq!(archive.len(), snapshot.files.len() + 2);
    archive.extract(&exported)?;
    assert!(!exported.join("private.pem").exists());
    assert!(!exported.join("data/auth/secret").exists());
    let copy = backup::restore(&exported, &root.join("restored")).await?;
    assert_eq!(copy.files.len(), snapshot.files.len());
    assert!(copy.files.contains_key("auth/accounts.sqlite3"));
    assert!(copy.files.contains_key("app.sqlite3"));
    fs::write(source.join("data/app.sqlite3"), b"corrupt")?;
    assert!(Archive::verified(source.clone()).await.is_err());
    fs::write(source.join("backup.sha256"), b"wrong")?;
    assert!(index(downloads.root)?.is_empty());
    drop(db);
    Ok(())
}
