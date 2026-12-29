//! The Unix peer must be the running web child. No shell commands or
//! arbitrary downloads are accepted through this channel.
use super::super::{
    manifest as rel,
    protocol::{LIMIT, Phase, Report, Request},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::FileTypeExt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Child,
    sync::mpsc,
    time::timeout,
};

pub(super) struct Ticket {
    pub version: String,
    pub digest: String,
}
impl Ticket {
    pub fn matches(&self, r: &rel::Verified) -> bool {
        self.version == r.info.version && self.digest == hex::encode(Sha256::digest(&r.envelope))
    }
}
pub(super) struct Control {
    pub path: PathBuf,
    pid: AtomicU32,
    progress: Mutex<Report>,
    tx: mpsc::Sender<Ticket>,
}

impl Control {
    pub fn open(root: &std::path::Path) -> Result<(Arc<Self>, mpsc::Receiver<Ticket>)> {
        let path = root.join(".qx-updater.sock");
        // The process holds the deployment lease before replacing a stale socket.
        if let Ok(m) = path.symlink_metadata() {
            ensure!(m.file_type().is_socket(), "Unexpected update socket path");
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let (tx, rx) = mpsc::channel(1);
        let control = Arc::new(Self {
            path,
            pid: AtomicU32::new(0),
            progress: Mutex::new(Report::default()),
            tx,
        });
        let endpoint = control.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // Reject all other processes even when they share the Unix uid.
                let Some(pid) = stream.peer_cred().ok().and_then(|c| c.pid()) else {
                    continue;
                };
                if pid <= 0 || pid as u32 != endpoint.pid.load(Ordering::Acquire) {
                    continue;
                }
                let _ = timeout(Duration::from_secs(2), endpoint.serve(stream, pid as u32)).await;
            }
        });
        Ok((control, rx))
    }
    pub fn bind(&self, child: &Child) -> Result<()> {
        self.pid
            .store(child.id().context("No web child")?, Ordering::Release);
        Ok(())
    }
    pub fn suspend(&self) {
        self.pid.store(0, Ordering::Release);
    }
    pub fn phase(&self, phase: Phase) {
        let mut r = self.progress.lock().unwrap();
        if r.phase.active() {
            r.phase = phase;
            println!("Site upgrade {} v{} {:?}", r.id, r.version, phase);
        }
    }
    fn dispatch(&self, request: Request) -> Result<Report> {
        let mut progress = self.progress.lock().unwrap();
        if let Request::Install {
            id,
            version,
            digest,
        } = request
        {
            let hex = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
            rel::version(&version)?;
            ensure!(hex(&id, 32) && hex(&digest, 64), "Invalid upgrade request");
            if !progress.phase.active() && progress.id != id {
                self.tx.try_send(Ticket {
                    version: version.clone(),
                    digest,
                })?;
                *progress = Report {
                    id,
                    version,
                    phase: Phase::Verify,
                };
                println!("Site upgrade {} v{} Verify", progress.id, progress.version);
            }
        }
        Ok(progress.clone())
    }
    async fn serve(&self, mut stream: UnixStream, pid: u32) -> Result<()> {
        let mut msg = Vec::new();
        (&mut stream).take(LIMIT + 1).read_to_end(&mut msg).await?;
        ensure!(
            msg.len() as u64 <= LIMIT && self.pid.load(Ordering::Acquire) == pid,
            "Invalid upgrade caller"
        );
        let reply = self.dispatch(serde_json::from_slice(&msg)?)?;
        stream.write_all(&serde_json::to_vec(&reply)?).await?;
        stream.shutdown().await?;
        Ok(())
    }
}
