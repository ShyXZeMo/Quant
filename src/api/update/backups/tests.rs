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

#[tokio::test]
async fn first_upgrade_streams_compact_v2_and_retains_old_download_identity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let data = root.join("data");
    let _db = Store::open(&data).await?;
    let dir = root.join("managed");
    fs::create_dir(&dir)?;
    let upgrade = dir.join(format!("before-0.4.8-{}", "a".repeat(32)));
    let older = dir.join(format!("before-0.4.6-{}", "b".repeat(32)));
    for path in [&upgrade, &older] {
        backup::snapshot(&data, path, true).await?;
    }
    let items = index(dir)?;
    let latest = items.iter().find(|b| b.target == "0.4.8").unwrap();
    assert!(latest.compact && latest.stored_bytes > latest.bytes);
    assert!(!latest.groups.contains_key("market"));
    let old = items.iter().find(|b| b.target == "0.4.6").unwrap();
    assert!(!old.compact && old.stored_bytes == old.bytes);
    let original = Archive::verified(older.clone()).await?;
    let downloaded = Archive::transfer(older.clone(), delivery(&old.target)).await?;
    assert!(export(&original, io::sink())?.proof == export(&downloaded, io::sink())?.proof);
    let projected = Archive::transfer(upgrade.clone(), delivery(&latest.target)).await?;
    let mut bytes = Vec::new();
    let received = export(&projected, &mut bytes)?;
    let unprojected = Archive::verified(upgrade.clone()).await?;
    let wrong = export(&unprojected, io::sink())?;
    let full_proof = Proof {
        bytes: wrong.proof.bytes,
        sha256: wrong.proof.sha256.clone(),
    };
    assert!(retire(projected, full_proof, Some(&wrong)).is_err());
    assert!(upgrade.join("data/market.sqlite3").is_file());
    let exported = root.join("download");
    zip::ZipArchive::new(Cursor::new(bytes))?.extract(&exported)?;
    let restored = root.join("restore");
    let m = backup::restore(&exported, &restored).await?;
    assert!(m.is_compact());
    assert!(!m.files.contains_key("market.sqlite3"));
    assert!(restored.join("auth/accounts.sqlite3").is_file());
    assert!(restored.join("TRADING_DISABLED").is_file());
    // A manager restart discards in-memory receipts. The disk proof alone
    // must still match a regenerated projection of this specific backup.
    retire(
        Archive::transfer(upgrade.clone(), archive::Delivery::Compact).await?,
        received.proof,
        None,
    )?;
    assert!(!upgrade.exists());
    backup::verify(&older).await?;
    Ok(())
}

#[tokio::test]
async fn first_summary_upgrade_repackages_only_its_own_snapshot_and_verifies_after_restart()
-> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let data = root.join("data");
    let _db = Store::open(&data).await?;
    let dir = root.join("downloads");
    fs::create_dir(&dir)?;
    let old = dir.join(format!("before-0.5.0-{}", "a".repeat(32)));
    let next = dir.join(format!("before-0.5.1-{}", "b".repeat(32)));
    let native = dir.join(format!("before-0.5.2-{}", "c".repeat(32)));
    for path in [&old, &next] {
        backup::compact_snapshot(&data, path, true).await?;
    }
    backup::summary_snapshot(&data, &native, true).await?;
    let list = index(dir.clone())?;
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|v| v.summary_only == (v.target != "0.5.0")));
    let mode = delivery("0.5.1");
    let old_zip = Archive::verified(old.clone()).await?;
    let downloaded = Archive::transfer(old.clone(), delivery("0.5.0")).await?;
    assert!(export(&old_zip, io::sink())?.proof == export(&downloaded, io::sink())?.proof);
    let original = Archive::verified(next.clone()).await?;
    let mut buf = Vec::new();
    let proof = export(&Archive::transfer(next.clone(), mode).await?, &mut buf)?.proof;
    let first = export(&original, io::sink())?.proof;
    assert!(first != proof);
    assert!(retire(Archive::transfer(next.clone(), mode).await?, first, None).is_err());
    let dest = root.join("from-browser");
    zip::ZipArchive::new(Cursor::new(buf))?.extract(&dest)?;
    let restored = root.join("restore");
    let manifest = backup::restore(&dest, &restored).await?;
    assert!(manifest.summary_only() && restored.join("SUMMARY_RESTORE").is_file());
    assert!(
        restored.join("auth/accounts.sqlite3").is_file()
            && restored.join("TRADING_DISABLED").is_file()
    );
    let direct = Archive::transfer(native.clone(), mode).await?;
    assert!(
        export(&direct, io::sink())?.proof
            == export(&Archive::verified(native.clone()).await?, io::sink())?.proof
    );
    // A new web process has no cached receipt. The regenerated ZIP must match.
    retire(Archive::transfer(next.clone(), mode).await?, proof, None)?;
    assert!(!next.exists());
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    assert!(!backup::verify(&old).await?.summary_only());
    assert!(backup::verify(&native).await?.summary_only());
    Ok(())
}
