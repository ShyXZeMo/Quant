#[path = "support/access.rs"]
mod access;
use access::user;
use anyhow::Result;
use quantxzemo::{
    backtest::{
        self,
        scan::{self, Grid},
    },
    config::Job,
    domain::decode,
    jobs::{self, Scan},
    storage::Store,
};
use serde_json::json;
use tempfile::tempdir;

fn job() -> Job {
    decode(include_bytes!("../examples/rising.json")).unwrap()
}
fn grid(values: &[u32]) -> Grid {
    serde_json::from_value(
        json!({"dimensions":[{"path":"/strategy/leverage","values":values},
        {"path":"/simulation/fee_bps","values":[0,10]}]}),
    )
    .unwrap()
}

#[test]
fn grid_has_a_stable_order_and_independently_verifiable_reports() -> Result<()> {
    let tmp = tempdir()?;
    let g = grid(&[1, 2]);
    let out = tmp.path().join("grid");
    let results = scan::run(job(), &g, tmp.path(), &out)?;
    assert_eq!(results.len(), 4);
    assert_eq!(results[0].directory, "trial-001");
    assert_eq!(results[2].directory, "trial-002");
    assert!(results[0].summary.return_pct > results[2].summary.return_pct);
    for row in &results {
        backtest::verify(&out.join(&row.directory))?;
    }
    assert!(g.combinations(3).is_err());
    assert!(grid(&[1, 1]).combinations(4).is_err());
    let mut other = g;
    other.dimensions[0].path = "/data/bars/0/close".into();
    assert!(other.combinations(16).is_err());
    let out = tmp.path().join("invalid");
    assert!(scan::run(job(), &grid(&[1, 0]), tmp.path(), &out).is_err());
    assert!(!out.exists());
    Ok(())
}

#[tokio::test]
async fn scans_are_atomic_isolated_and_respect_queue_limits() -> Result<()> {
    let tmp = tempdir()?;
    let db = Store::open(tmp.path()).await?;
    let editor = user(&db, "one", false).await;
    let viewer = user(&db, "one", true).await;
    let spec = |values: &[u32]| Scan {
        job: job(),
        grid: grid(values),
    };
    assert!(db.scan(&viewer, spec(&[1, 2])).await.is_err());
    assert!(db.scan(&editor, spec(&[1, 0])).await.is_err());
    assert!(db.jobs(&editor).await?.is_empty());
    let batch = db.scan(&editor, spec(&[1, 2])).await?;
    assert!(batch.batch.is_some());
    assert_eq!(batch.ids.len(), 4);
    for id in batch.ids {
        assert!(jobs::once(&db).await?);
        let row = db.job(&viewer, &id).await?.unwrap();
        assert_eq!(row.batch, batch.batch);
        assert_eq!(row.parameters.unwrap().len(), 2);
        assert_eq!(row.status, "completed");
    }
    for _ in 0..2 {
        db.scan(&editor, spec(&[1, 2, 3, 4, 5, 6, 7, 8])).await?;
    }
    assert!(db.scan(&editor, spec(&[1, 2])).await.is_err());
    assert_eq!(db.jobs(&editor).await?.len(), 36);
    Ok(())
}
