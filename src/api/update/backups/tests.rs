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
    assert_eq!(entries[0].groups.values().sum::<u64>(), entries[0].bytes);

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

#[tokio::test]
async fn only_the_exact_zip_retires_the_named_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let _db = Store::open(&root.join("db")).await?;
    let snapshots = root.join("updates");
    fs::create_dir(&snapshots)?;
    let sibling = snapshots.join("before-manual-keep");
    fs::create_dir(&sibling)?;
    fs::write(sibling.join("keep"), "other backup")?;
    let downloads = Downloads {
        root: snapshots.clone(),
        transfer: Arc::default(),
    };
    for cached in [false, true] {
        let source = snapshots.join(format!("before-{KEY}"));
        backup::snapshot(&root.join("db"), &source, true).await?;
        let zip = body(
            Archive::verified(source.clone()).await?,
            downloads.reserve().ok().unwrap(),
        );
        let saved = axum::body::to_bytes(zip, 32 * 1024 * 1024).await?;
        let proof = || Proof {
            bytes: saved.len() as u64,
            sha256: hex::encode(Sha256::digest(&saved)),
        };
        let mut guard = downloads.reserve().ok().unwrap();
        assert!(guard.is_some());
        if !cached {
            *guard = None
        }
        let load = || Archive::verified(source.clone());
        let mut truncated = proof();
        truncated.bytes -= 1;
        assert!(retire(load().await?, truncated, guard.as_ref()).is_err());
        let mut changed = proof();
        changed.sha256 = "0".repeat(64);
        assert!(retire(load().await?, changed, guard.as_ref()).is_err());
        fs::write(source.join("extra"), "must not delete")?;
        assert!(retire(load().await?, proof(), guard.as_ref()).is_err());
        assert_eq!(fs::read_to_string(source.join("extra"))?, "must not delete");
        fs::remove_file(source.join("extra"))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&sibling, source.join("unexpected"))?;
            assert!(retire(load().await?, proof(), guard.as_ref()).is_err());
            fs::remove_file(source.join("unexpected"))?;
        }
        retire(load().await?, proof(), guard.as_ref())?;
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(sibling.join("keep"))?, "other backup");
        assert_eq!(fs::read_dir(&snapshots)?.count(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn broken_pipe_never_removes_the_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let _db = Store::open(&root.join("db")).await?;
    let source = root.join(format!("before-{KEY}"));
    backup::snapshot(&root.join("db"), &source, true).await?;
    struct Broken;
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let archive = Archive::verified(source.clone()).await?;
    assert!(export(&archive, Broken).is_err());
    backup::verify(&source).await?;
    Ok(())
}
