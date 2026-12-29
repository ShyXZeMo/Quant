use super::{Api, configured_router, mcp::Site, upgrade::Upgrade};
use crate::{config::Job, domain::decode, jobs, storage::Store, strategy::Imported};
use anyhow::{Context, Result, ensure};
use axum::Json;
use std::{net::SocketAddr, path::PathBuf, process::Command};

pub(super) async fn templates() -> Api<Json<Vec<Job>>> {
    let main: Job = decode(include_bytes!("../../examples/trend.json"))?;
    let preset: Imported = decode(include_bytes!("../../config/ut-hull.json"))?;
    let ut = Job {
        strategy: preset.strategy,
        simulation: preset.simulation.context("缺少模板成本")?,
        ..main.clone()
    };
    Ok(Json(vec![
        main,
        ut,
        decode(include_bytes!("../../examples/rising.json"))?,
        decode(include_bytes!("../../examples/falling.json"))?,
    ]))
}

fn browser(url: &str) -> Result<()> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(url).spawn()?;
    Ok(())
}

fn web_dir(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure!(path.join("index.html").is_file(), "指定目录缺少 index.html");
        return Ok(path);
    }
    let exe = std::env::current_exe()?;
    let base = exe.parent().context("无法定位程序目录")?;
    for path in [base.join("web"), PathBuf::from("web/dist")] {
        if path.join("index.html").is_file() {
            return Ok(path);
        }
    }
    anyhow::bail!("工作台资源缺失，请从完整发布包启动，或在 web/ 运行 npm ci 和 npm run build")
}

pub async fn serve(
    db: Store,
    listen: SocketAddr,
    web: Option<PathBuf>,
    open: bool,
    worker: bool,
    runner: bool,
) -> Result<()> {
    let web = std::fs::canonicalize(web_dir(web)?)?;
    ensure!(
        !db.root.starts_with(&web) && !web.starts_with(db.root.as_ref()),
        "静态网页与持久化数据目录不能互相包含"
    );
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .context("工作台地址不可用")?;
    let addr = listener.local_addr()?;
    let site = Site::configured(addr, open)?;
    let local_mcp = site.as_ref().is_some_and(Site::local);
    let desktop = addr.ip().is_loopback() && (site.is_none() || local_mcp);
    let mut workers = Vec::new();
    workers.push(tokio::spawn(crate::workbench::feeds::serve(db.clone())));
    if runner && !db.root.join("TRADING_DISABLED").try_exists()? {
        let owner = crate::workbench::supervisor::Supervisor::claim(db.clone()).await?;
        workers.push(tokio::spawn(async move {
            if let Err(e) = Box::pin(owner.serve()).await {
                eprintln!("策略执行端已停止 {e:#}");
            }
        }));
    }
    println!("QuantXZeMo  http://{addr}  ·  Ctrl+C 退出");
    let mut upgrade = Upgrade::default();
    if open && desktop {
        upgrade = Upgrade::desktop(&db).await?;
        if browser(&format!("http://{addr}{}", upgrade.path())).is_err() {
            eprintln!(
                "无法自动打开浏览器，请访问 http://{addr}/?v={} 注册或登录。",
                crate::VERSION
            );
        }
    }
    if worker {
        workers.push(tokio::spawn(jobs::worker(db.clone())));
    }
    let (updates, mut restarts) =
        super::update::Updates::new(web.clone(), desktop, addr, site.as_ref())?;
    let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let app = configured_router(db, web, upgrade, site).layer(axum::Extension(updates));
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = stop_rx.await;
    })
    .into_future();
    let restart = {
        tokio::pin!(server);
        let change = tokio::select! {
            result=&mut server=>{result?;return Ok(());},
            result=restarts.recv()=>result,
            _=tokio::signal::ctrl_c()=>None
        };
        let _ = stop.send(());
        if change.is_some() {
            // The update response needs to reach the page. Open quote streams
            // must not keep the old listener alive indefinitely.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
        } else {
            server.await?;
        }
        change
    };
    for worker in workers {
        worker.abort();
        let _ = worker.await;
    }
    if let Some(restart) = restart {
        restart.launch(addr, worker, runner, local_mcp).await?;
    }
    Ok(())
}
