use anyhow::Result;
use quantxzemo::{
    config::Job,
    domain::decode,
    storage::Store,
    trading::{Recording, Status, Trader},
    workspace::Access,
};
use std::collections::BTreeMap;

fn sample() -> Job {
    decode(include_bytes!("../examples/rising.json")).unwrap()
}
fn recorded() -> Recording {
    decode(include_bytes!("../examples/receipts.json")).unwrap()
}
fn access(workspace: &str) -> Access {
    Access {
        workspace: workspace.to_owned(),
        role: "viewer".into(),
    }
}

#[tokio::test]
async fn persisted_paper_replay_survives_partial_restart_and_rejects_conflict() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path()).await?;
    let mut short = sample();
    short.data.bars.truncate(2);
    let trader = Trader::open(&store, "w", "desk", &short, false, false).await?;
    let partial = trader.run(&short, None).await?;
    assert_eq!(
        (partial.long_lots, partial.pending, partial.fills),
        (2, 1, 1)
    );
    assert!(
        Trader::open(&store, "w", "desk", &short, false, false)
            .await
            .is_err()
    );
    drop(trader);
    assert!(
        Trader::open(&store, "other", "desk", &short, false, false)
            .await
            .is_err()
    );
    let trader = Trader::open(&store, "w", "desk", &sample(), false, false).await?;
    let completed = trader.run(&sample(), None).await?;
    assert_eq!(completed.cash, 1016.379);
    assert_eq!(completed, trader.run(&sample(), None).await?);
    assert_eq!(completed.fills, 4);
    assert_eq!(store.execution_views(&access("w")).await?, vec![completed]);
    assert!(store.execution_views(&access("other")).await?.is_empty());
    let mut gap = sample();
    gap.data.bars.remove(5);
    assert!(trader.run(&gap, None).await.is_err());
    let mut changed = sample();
    changed.data.bars[0].high += 1.;
    assert!(trader.run(&changed, None).await.is_err());
    assert!(trader.run(&short, None).await.is_err());
    Ok(())
}

#[tokio::test]
async fn duplicate_receipts_disconnect_requires_reconciliation_and_matches_backtest() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path()).await?;
    let job = sample();
    let t = Trader::open(&store, "w", "fx", &job, true, false).await?;
    let mut tape = recorded();
    let repeated = tape.batches[1].fills[0].clone();
    tape.batches[1].fills.push(repeated.clone());
    tape.batches[2].status = Status::Unknown;
    tape.batches[2].fills.clear();
    assert!(t.run(&job, Some(&tape)).await.is_err());
    let views = store.execution_views(&access("w")).await?;
    assert_eq!(views[0].state, "待对账");
    assert_eq!(views[0].fills, 1);
    assert_eq!(views[0].cash, 999.8);
    drop(t);
    let t = Trader::open(&store, "w", "fx", &job, true, false).await?;
    let mut tape = recorded();
    assert!(t.run(&job, Some(&tape)).await.is_err());
    let batch = &mut tape.batches[2];
    batch.status = Status::Reconciled;
    batch.fills.insert(0, repeated);
    batch.positions = Some([4, 0]);
    batch.resting = Some(BTreeMap::new());
    assert!(t.run(&job, Some(&tape)).await.is_err());
    tape.batches[2].positions = Some([3, 0]);
    let result = t.run(&job, Some(&tape)).await?;
    assert_eq!(
        (result.cash, result.long_lots, result.fills),
        (1016.379, 0, 4)
    );
    assert_eq!(t.run(&job, Some(&tape)).await?, result);
    let mut revised = tape.clone();
    revised.batches[1].fills[0].receipt.fee += 0.1;
    assert!(t.run(&job, Some(&revised)).await.is_err());
    revised.batches[2].fills.clear();
    assert!(t.run(&job, Some(&revised)).await.is_err());
    assert_eq!(t.run(&job, Some(&tape)).await?, result);
    let paper = Trader::open(&store, "w", "fx", &job, false, false).await?;
    let p = paper.run(&job, None).await?;
    assert_eq!(p.cash, result.cash);
    let path = |env: &str| {
        temp.path()
            .join("execution/offline")
            .join(env)
            .join("fx/ledger.sqlite3")
    };
    let mut expected = vec![];
    for env in ["paper", "recorded"] {
        let db = quantxzemo::storage::database::connect(&path(env), 1).await?;
        let rows: Vec<String> = sqlx::query_scalar("SELECT step FROM decisions ORDER BY ts")
            .fetch_all(&db)
            .await?;
        if env == "paper" {
            expected = rows;
        } else {
            assert_eq!(expected, rows);
        }
        db.close().await;
    }
    Ok(())
}
