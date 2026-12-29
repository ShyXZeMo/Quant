//! Linux managed site. Only an existing owner-authorized update request
//! can stage a release. Service startup does not modify any plugin grant.
mod control;
mod gateway;
mod release;

use super::{manifest, protocol::Phase};
use anyhow::{Context, Result, bail, ensure};
use control::{Control, Ticket};
use gateway::Route;
use release::Layout;
use std::{
    net::IpAddr,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
    time::{sleep, timeout},
};

#[derive(clap::Args)]
pub struct Deploy {
    /// 独立部署目录，含 current、releases、data 和 backups
    #[arg(long, default_value = ".", env = "QUANTXZEMO_DEPLOY_ROOT")]
    root: PathBuf,
    /// 浏览器和 MCP 使用的完整 HTTPS 来源
    #[arg(long, env = "QUANTXZEMO_PUBLIC_ORIGIN")]
    origin: String,
    /// 若代理改写 Host，指定回源主机名。此模式还需原始 X-Forwarded-Host
    #[arg(long, env = "QUANTXZEMO_UPSTREAM_HOST")]
    upstream_host: Option<String>,
    /// 代理回源监听地址，默认只接收本机代理
    #[arg(long, default_value = "127.0.0.1", env = "QUANTXZEMO_BIND")]
    bind: IpAddr,
    /// 回源端口。未指定时依次读取 PORT、SERVER_PORT
    #[arg(long, env = "QUANTXZEMO_PORT")]
    port: Option<u16>,
    /// 仅用于内部服务的回环端口
    #[arg(long, default_value_t = 8787)]
    backend_port: u16,
    /// 仅在空目录安装最新签名发行版。已有数据不会被重建
    #[arg(long)]
    init: bool,
    /// 启用模拟及执行服务。默认只开研究和网页
    #[arg(long, conflicts_with = "full")]
    runner: bool,
    /// 允许账户所有者复核实盘
    #[arg(long, requires = "runner")]
    enable_live: bool,
    /// 允许已有签名授权的插件按原权限运行
    #[arg(long, requires = "enable_live")]
    allow_plugin_live: bool,
    /// 启用执行端、所有者实盘复核与已签名授权的插件
    #[arg(long)]
    full: bool,
    /// 迁移时如有待核对或活动任务，保留网页，暂不启用执行端
    #[arg(long)]
    idle_start: bool,
}

struct SiteProcess {
    layout: Layout,
    route: Route,
    control: Arc<Control>,
    active: Arc<AtomicBool>,
    policy: Policy,
}
#[derive(Default)]
struct Policy {
    runner: bool,
    owner: bool,
    plugin: bool,
}
impl Policy {
    fn apply(&self, cmd: &mut Command) {
        if !self.runner {
            cmd.arg("--no-runner");
        }
        cmd.env("QUANTXZEMO_ENABLE_LIVE", if self.owner { "1" } else { "0" })
            .env("QUANTXZEMO_AGENT_LIVE", if self.plugin { "1" } else { "0" });
    }
}
impl Deploy {
    fn port(&self) -> Result<u16> {
        if let Some(value) = self.port {
            return Ok(value);
        }
        for key in ["PORT", "SERVER_PORT"] {
            if let Ok(v) = std::env::var(key)
                && !v.trim().is_empty()
            {
                return v.parse().with_context(|| format!("无效端口 {key}"));
            }
        }
        bail!("请指定 --port 或提供 PORT / SERVER_PORT")
    }

    pub async fn serve(self, data: Option<PathBuf>) -> Result<()> {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
        let port = self.port()?;
        let route = Route::new(
            &self.origin,
            self.upstream_host.as_deref(),
            port,
            self.backend_port,
        )?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut term = signal(SignalKind::terminate())?;
        let (layout, _lease) = Layout::open(&self.root, data, self.init)?;
        let listener = tokio::net::TcpListener::bind((self.bind, port))
            .await
            .context("回源地址不可用")?;
        let first = layout.prepare().await?;
        let mut policy = Policy {
            runner: self.runner || self.full,
            owner: self.enable_live || self.full,
            plugin: self.allow_plugin_live || self.full,
        };
        if policy.runner {
            if layout.data.join("TRADING_DISABLED").try_exists()? {
                eprintln!("数据目录已有执行禁用标记，保留网页与研究服务。");
                policy = Policy::default();
            } else if self.idle_start
                && !first
                && let Err(e) = layout.idle().await
            {
                eprintln!("迁移检查未通过，保留网页与研究服务。{e:#}");
                policy = Policy::default();
            }
        }
        let (control, mut requests) = Control::open(&layout.root)?;
        let active = Arc::new(AtomicBool::new(false));
        let host = SiteProcess {
            layout,
            route,
            control,
            active,
            policy,
        };
        let mut child = host.boot().await?;
        host.active.store(true, Ordering::Release);
        let mut server = tokio::spawn(gateway::serve(
            listener,
            host.active.clone(),
            host.route.clone(),
        ));
        println!(
            "Managed site ready · {} · {}:{port}",
            host.route.site.origin(),
            self.bind
        );
        println!(
            "Server started successfully. Listening on {}:{port}",
            self.bind
        );
        // A hosting panel may signal an orderly shutdown via its stdin.
        // No upgrade, login, filesystem or shell commands are accepted.
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if matches!(line.trim(), "stop" | "exit" | "quit" | "^C") {
                    let _ = tx.blocking_send(());
                    break;
                }
            }
        });
        loop {
            tokio::select! {
                _=interrupt.recv()=>break,
                _=term.recv()=>break,
                Some(())=rx.recv()=>break,
                result=&mut server=>{result??;break;}
                code=child.wait()=>bail!("Engine ended {}",code?),
                Some(ticket)=requests.recv()=>{
                    if let Err(e)=Box::pin(host.update(ticket,&mut child)).await{
                        host.control.phase(Phase::Failed);
                        eprintln!("Site update refused: {e:#}");
                        ensure!(host.active.load(Ordering::Acquire),"未能恢复站点，停止服务");
                    }
                }
            }
        }
        host.active.store(false, Ordering::Release);
        server.abort();
        stop(&mut child).await?;
        println!("Stopped.");
        Ok(())
    }
}

async fn stop(child: &mut Child) -> Result<()> {
    use rustix::process::{Pid, Signal, kill_process};
    if let Some(pid) = child.id().and_then(|v| Pid::from_raw(v as i32)) {
        let _ = kill_process(pid, Signal::INT);
        match timeout(Duration::from_secs(12), child.wait()).await {
            Ok(result) => {
                result?;
            }
            Err(_) => child.kill().await?,
        }
    }
    Ok(())
}

impl SiteProcess {
    async fn boot(&self) -> Result<Child> {
        let info = self.layout.release()?;
        let backend = self.route.backend;
        let mut cmd = Command::new(self.layout.pointer().join("quantxzemo"));
        cmd.current_dir(&self.layout.root)
            .arg("--data")
            .arg(&self.layout.data)
            .args(["web", "--no-open", "--listen", &backend.to_string()])
            .env("QUANTXZEMO_UPDATE_SOCKET", &self.control.path)
            .env("QUANTXZEMO_UPDATE_BACKUPS", &self.layout.downloads)
            .env("QUANTXZEMO_SECURE_COOKIE", "1")
            .env("QUANTXZEMO_REQUIRE_INVITE", "1")
            .env(
                "QUANTXZEMO_BOOTSTRAP_INVITE_FILE",
                self.layout.root.join("invite.txt"),
            )
            .env("QUANTXZEMO_MCP_ORIGIN", self.route.site.origin());
        self.policy.apply(&mut cmd);
        let mut child = cmd.stdin(Stdio::null()).kill_on_drop(true).spawn()?;
        self.control.bind(&child)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()?;
        let probe = async {
            for _ in 0..150 {
                sleep(Duration::from_millis(200)).await;
                if let Some(code) = child.try_wait()? {
                    bail!("子进程启动失败 {code}");
                }
                if let Ok(resp) = client.get(format!("http://{backend}/health")).send().await
                    && resp.status().is_success()
                    && let Ok(body) = resp.text().await
                    && let Ok(json) = serde_json::from_str::<serde_json::Value>(&body)
                    && json["ok"] == true
                    && json["version"] == info.engine
                {
                    let settings = client
                        .get(format!("http://{backend}/api/auth/options"))
                        .send()
                        .await?
                        .error_for_status()?
                        .text()
                        .await?;
                    let options: serde_json::Value = serde_json::from_str(&settings)?;
                    ensure!(options["invite_required"] == true, "未开启邀请保护");
                    if self.policy.runner && !self.layout.runner_ready(self.policy.owner).await? {
                        continue;
                    }
                    ensure!(child.try_wait()?.is_none(), "子进程已退出");
                    return Ok(());
                }
            }
            bail!("站点启动检查超时")
        }
        .await;
        if let Err(e) = probe {
            self.control.suspend();
            stop(&mut child).await?;
            return Err(e);
        }
        println!(
            "Healthy: Quant v{} (engine {}) · web + worker{}.",
            info.version,
            info.engine,
            if self.policy.runner { " + runner" } else { "" }
        );
        println!(
            "Live authorization: {}.",
            if self.policy.plugin {
                "owner review + existing signed plugin grants"
            } else if self.policy.owner {
                "owner review, web only"
            } else {
                "disabled by deployment"
            }
        );
        Ok(child)
    }

    async fn update(&self, ticket: Ticket, child: &mut Child) -> Result<()> {
        let check = |e| {
            self.control.phase(Phase::Blocked);
            e
        };
        self.layout.idle().await.map_err(check)?;
        let next = manifest::latest().await?;
        let old = self.layout.release()?;
        if !ticket.matches(&next)
            || manifest::version(&next.info.version)? <= manifest::version(&old.version)?
            || manifest::version(&next.info.engine)? < manifest::version(&old.engine)?
        {
            self.control.phase(Phase::Changed);
            bail!("请求的发行版已变化或低于当前版本");
        }
        self.control.phase(Phase::Download);
        let staged = self.layout.stage(&next).await?;
        let previous = self.layout.target()?;
        self.active.store(false, Ordering::Release);
        let guard = match self.layout.freeze().await {
            Ok(g) => g,
            Err(e) => {
                self.active.store(true, Ordering::Release);
                return Err(check(e));
            }
        };
        self.control.suspend();
        stop(child).await?;
        let mut result = async {
            self.control.phase(Phase::Backup);
            self.layout.idle().await.map_err(check)?;
            self.layout.backup(&next.info.version, &guard).await?;
            self.layout.idle().await.map_err(check)?;
            self.control.phase(Phase::Restart);
            self.layout.switch(&staged)
        }
        .await;
        drop(guard);
        if result.is_err() && self.layout.target()? != previous {
            self.layout.switch(&previous)?;
        }
        *child = match self.boot().await {
            Ok(c) => c,
            Err(e) if self.layout.target()? != previous => {
                self.layout.switch(&previous)?;
                let old = self.boot().await.context("旧版恢复失败")?;
                self.control.phase(Phase::Restored);
                result = Err(e.context("已恢复旧版"));
                old
            }
            Err(e) => return Err(e),
        };
        self.active.store(true, Ordering::Release);
        result?;
        self.control.phase(Phase::Healthy);
        Ok(())
    }
}
