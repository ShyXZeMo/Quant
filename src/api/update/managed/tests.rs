use super::*;
use crate::workspace::Access;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn only_https_admin_in_own_writable_workspace_can_submit() -> Result<()> {
    let manager = Manager {
        socket: "/test/manager.sock".into(),
        site: Site::parse("https://demo.example")?,
    };
    let mut admin = Principal {
        username: "test".into(),
        home: "home".into(),
        admin: true,
        owner: "test".into(),
        access: Access {
            workspace: "home".into(),
            role: "editor".into(),
        },
    };
    let mut headers = HeaderMap::new();
    headers.insert("host", "demo.example".parse()?);
    let peer = "127.0.0.1:8000".parse()?;
    assert!(manager.allows(peer, &admin, &headers, false));
    assert!(!manager.allows(peer, &admin, &headers, true));
    headers.insert("origin", "https://demo.example".parse()?);
    assert!(manager.allows(peer, &admin, &headers, true));
    assert!(!manager.allows("192.0.2.1:8000".parse()?, &admin, &headers, true));
    admin.admin = false;
    assert!(!manager.allows(peer, &admin, &headers, true));
    admin.admin = true;
    admin.access.workspace = "shared".into();
    assert!(!manager.allows(peer, &admin, &headers, true));
    admin.access.workspace = "home".into();
    admin.access.role = "reader".into();
    assert!(!manager.allows(peer, &admin, &headers, true));
    admin.access.role = "editor".into();
    for origin in ["https://elsewhere.example", "http://demo.example", "null"] {
        headers.insert("origin", origin.parse()?);
        assert!(!manager.allows(peer, &admin, &headers, true));
    }
    headers.insert("origin", "https://demo.example".parse()?);
    headers.append("origin", "https://demo.example".parse()?);
    assert!(!manager.allows(peer, &admin, &headers, true));
    Ok(())
}

#[tokio::test]
async fn bounded_status_protocol_rejects_unknown_fields_and_corrupt_replies() -> Result<()> {
    async fn run(payload: Vec<u8>) -> Result<Report> {
        let (client, mut peer) = tokio::io::duplex(2048);
        let server = async move {
            let mut raw = Vec::new();
            peer.read_to_end(&mut raw).await.unwrap();
            assert_eq!(&raw, br#"{"op":"status"}"#);
            peer.write_all(&payload).await.unwrap();
            peer.shutdown().await.unwrap();
        };
        let (_, reply) = tokio::join!(server, transfer(client, Request::Status));
        let r = reply?;
        validate(&r)?;
        Ok(r)
    }
    assert_eq!(
        run(serde_json::to_vec(&Report::default())?).await?.phase,
        Phase::Idle
    );
    let mut r = Report {
        phase: Phase::Verify,
        id: "a".repeat(32),
        version: "1.2.3".into(),
    };
    assert!(run(serde_json::to_vec(&r)?).await?.phase.active());
    r.version = "../bad".into();
    assert!(run(serde_json::to_vec(&r)?).await.is_err());
    assert!(
        run(br#"{"phase":"idle","id":"","version":"","extra":"x"}"#.to_vec())
            .await
            .is_err()
    );
    let mut bytes = serde_json::to_vec(&Report::default())?;
    bytes.resize(1025, b' ');
    assert!(run(bytes).await.is_err());
    assert!(
        serde_json::from_str::<Request>(
            r#"{"op":"install","version":"1.2.3","id":"x","digest":"y","url":"other"}"#
        )
        .is_err()
    );
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn managed_install_is_pinned_to_a_fresh_release_and_an_idle_store() -> Result<()> {
    use super::super::{Action, Updates, install::Installation, perform};
    use crate::storage::Store;
    use axum::{
        Extension, Json,
        extract::{ConnectInfo, State},
    };
    use std::sync::Arc;
    use tokio::{
        net::UnixListener,
        sync::{Mutex, mpsc},
    };

    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path()).await?;
    let socket = temp.path().join("updates.sock");
    let listener = UnixListener::bind(&socket)?;
    let (restart, _) = mpsc::channel(1);
    let now = chrono::Utc::now().timestamp();
    let envelope = b"verified fixture".to_vec();
    let release = Verified {
        info: serde_json::from_value(serde_json::json!({
            "version":"100.0.0","engine":"100.0.0","notes":"",
            "web":{"bytes":100,"sha256":"test"},"linux":{"bytes":200,"sha256":"test"}
        }))?,
        envelope: envelope.clone(),
        checked_at: now - 901,
    };
    let ctl = Arc::new(Updates {
        local: false,
        backups: None,
        manager: Some(Manager {
            socket,
            site: Site::parse("https://demo.example")?,
        }),
        app: Installation {
            web: temp.path().join("web"),
            exe: temp.path().join("exe"),
        },
        cache: Mutex::new(Some(release)),
        restart,
    });
    let submit = |version: &str, admin| {
        let mut headers = HeaderMap::new();
        headers.insert("host", "demo.example".parse().unwrap());
        headers.insert("origin", "https://demo.example".parse().unwrap());
        let user = Principal {
            username: "admin2".into(),
            home: "second".into(),
            admin,
            owner: "admin2".into(),
            access: Access {
                workspace: "second".into(),
                role: "editor".into(),
            },
        };
        perform(
            State(db.clone()),
            Extension(user),
            Extension(ctl.clone()),
            ConnectInfo("127.0.0.1:7000".parse().unwrap()),
            headers,
            Json(Action::Install {
                version: version.into(),
            }),
        )
    };
    assert!(submit("100.0.0", false).await.is_err());
    assert!(submit("100.0.0", true).await.is_err());
    ctl.cache.lock().await.as_mut().unwrap().checked_at = now;
    assert!(submit("101.0.0", true).await.is_err());
    let ledger =
        crate::storage::database::connect(&temp.path().join("execution/paper/ledger.sqlite3"), 1)
            .await?;
    sqlx::raw_sql("CREATE TABLE intents(status TEXT); INSERT INTO intents VALUES ('pending')")
        .execute(&ledger)
        .await?;
    assert!(submit("100.0.0", true).await.is_err());
    sqlx::query("UPDATE intents SET status='cancelled'")
        .execute(&ledger)
        .await?;

    let respond = async {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).await.unwrap();
        let Request::Install {
            id,
            version,
            digest,
        } = serde_json::from_slice(&bytes).unwrap()
        else {
            panic!("expected install")
        };
        assert_eq!(version, "100.0.0");
        assert_eq!(digest, hex::encode(Sha256::digest(envelope)));
        let data = serde_json::to_vec(&Report {
            id,
            version,
            phase: Phase::Verify,
        })
        .unwrap();
        peer.write_all(&data).await.unwrap();
        peer.shutdown().await.unwrap();
    };
    let (out, _) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(submit("100.0.0", true), respond)
    })
    .await?;
    let result = out.map_err(|_| anyhow::anyhow!("managed update refused"))?;
    assert_eq!(result["managed"], true);
    assert_eq!(result["progress"]["phase"], "verify");
    Ok(())
}
