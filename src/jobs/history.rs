//! An embedded snapshot is portable for offline runs. On the server it must
//! also match a completed report in the caller's own workspace.
use crate::{
    backtest::{self, Basis},
    config::Job,
    storage::Store,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};

impl Store {
    pub async fn basis(&self, access: &Access, id: &str) -> Result<Basis> {
        let path = self
            .report_path(access, id)
            .await?
            .context("该回测未完成或不可用")?;
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || backtest::basis(&path, id)).await?
    }

    pub async fn check_basis(&self, access: &Access, job: &Job) -> Result<()> {
        if let Some(basis) = &job.basis {
            ensure!(
                &self.basis(access, &basis.source).await? == basis,
                "回测样本与原报告不符，请重新选择"
            );
        }
        Ok(())
    }
}
