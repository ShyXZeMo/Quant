//! File-fed execution is independent of the lifetime of the HTTP server.
use anyhow::Result;
use quantxzemo::{
    config::Job,
    storage::{Store, read_json},
    trading::Trader,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(clap::Args)]
pub struct TraderArgs {
    #[arg(long)]
    spec: PathBuf,
    #[arg(long, default_value = "local")]
    workspace: String,
    #[arg(long)]
    account: String,
    #[arg(long)]
    receipts: Option<PathBuf>,
    #[arg(long)]
    follow: bool,
    #[arg(long)]
    acknowledge_restore: bool,
}

type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = path.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl TraderArgs {
    fn revision(&self) -> (Stamp, Stamp) {
        (stamp(&self.spec), self.receipts.as_deref().and_then(stamp))
    }

    async fn advance(&self, trader: &Trader, job: &Job) -> Result<()> {
        let recording = self.receipts.as_ref().map(|p| read_json(p)).transpose()?;
        let view = trader.run(job, recording.as_ref()).await?;
        println!("{}", serde_json::to_string(&view)?);
        Ok(())
    }

    pub async fn execute(self, store: Store) -> Result<()> {
        let mut observed = self.revision();
        let job: Job = read_json(&self.spec)?;
        let trader = Trader::open(
            &store,
            &self.workspace,
            &self.account,
            &job,
            self.receipts.is_some(),
            self.acknowledge_restore,
        )
        .await?;
        let mut result = self.advance(&trader, &job).await;
        if !self.follow {
            return result;
        }
        drop(job);
        loop {
            if let Err(e) = result {
                eprintln!("未推进到新输入末尾，等待更新或对账。{e:#}");
            }
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                let revision = self.revision();
                if revision != observed {
                    observed = revision;
                    break;
                }
            }
            result = match read_json(&self.spec) {
                Ok(next) => self.advance(&trader, &next).await,
                Err(e) => Err(e),
            };
        }
    }
}
