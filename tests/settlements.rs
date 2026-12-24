use anyhow::Result;
use quantxzemo::{
    backtest,
    config::Job,
    domain::decode,
    engine::Engine,
    exchange::replay_step,
    jobs::{self, Submission},
    storage::Store,
    strategy::Sizing,
};
use serde_json::json;

#[path = "support/access.rs"]
mod access;

fn baseline() -> Result<Job> {
    let mut job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let s = &mut job.strategy;
    s.groups.long =
        serde_json::from_value(json!({"mode":"all","rows":[{"formula":"price == 101"}]}))?;
    s.groups.exit_long =
        serde_json::from_value(json!({"mode":"all","rows":[{"formula":"price == 100"}]}))?;
    s.sizing = Sizing::Lots { lots: 1 };
    let first = job.data.bars[0];
    job.data.bars.clear();
    // Each group of three bars gives one entry, one exit and a fully settled trade.
    for i in 0..30 {
        let exit = if i % 4 == 0 { 98. } else { 105. };
        for (open, close) in [(100., 101.), (100., 100.), (exit, 99.)] {
            let mut b = first;
            b.ts += job.data.bars.len() as i64 * 60;
            b.liquidity_lots = None;
            b.open = open;
            b.close = close;
            b.high = 110.;
            b.low = 95.;
            job.data.bars.push(b);
        }
    }
    Ok(job)
}

#[tokio::test]
async fn both_kelly_budgets_use_only_previously_visible_results_in_the_same_workspace() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    let owner = access::user(&db, "research", false).await;
    let other = access::user(&db, "another", false).await;
    let mut job = baseline()?;
    let submit = |job| Submission {
        job,
        source_revision: None,
        resume_from: None,
    };
    let source = db.submit(&owner, submit(job.clone())).await?;
    assert!(db.basis(&owner, &source).await.is_err());
    assert!(jobs::once(&db).await?);
    assert!(db.basis(&other, &source).await.is_err());
    let basis = db.basis(&owner, &source).await?;
    assert_eq!(basis.points.len(), 30);
    assert_eq!(basis.before(job.data.bars[59].ts).unwrap().count(), 19);
    assert_eq!(basis.before(job.data.bars[60].ts).unwrap().count(), 20);
    job.basis = Some(basis);
    for method in [
        Sizing::Historical {
            fraction: 0.5,
            min_trades: 20,
        },
        Sizing::Settled {
            fraction: 0.5,
            min_trades: 20,
        },
    ] {
        job.strategy.sizing = method;
        let plan = job.compile()?;
        let mut engine = Engine::new(&job, &plan);
        for (i, bar) in job.data.bars.iter().enumerate() {
            let step = replay_step(&mut engine, &job, &plan, *bar)?;
            if i < 60 {
                assert!(step.orders.is_empty());
            }
            if i == 57 {
                let estimate = step.signal.unwrap().estimate.unwrap();
                assert_eq!(estimate.closed, 19);
                assert!(estimate.share.is_none());
            } else if i == 60 {
                let estimate = step.signal.unwrap().estimate.unwrap();
                assert_eq!(estimate.closed, 20);
                assert!(estimate.share.unwrap() > 0.);
                assert_eq!(step.orders.len(), 1);
            }
        }
        assert!(engine.account.stats.completed > 0);
        assert!(db.submit(&other, submit(job.clone())).await.is_err());
        let mut changed = job.clone();
        changed.strategy.risk.stop_long = Some("25".to_owned());
        assert!(changed.compile().is_err());
        let mut tampered = job.clone();
        tampered
            .basis
            .as_mut()
            .unwrap()
            .points
            .last_mut()
            .unwrap()
            .win_r += 10.;
        assert!(db.submit(&owner, submit(tampered)).await.is_err());
        let id = db.submit(&owner, submit(job.clone())).await?;
        assert!(jobs::once(&db).await?);
        let report = db.job(&owner, &id).await?.unwrap().summary.unwrap();
        assert_eq!(report.cash, engine.account.cash);
        assert_eq!(report.basis_source.as_deref(), Some(source.as_str()));
    }
    Ok(())
}

#[test]
fn a_nonpositive_kelly_estimate_cannot_open_a_position() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let report = dir.path().join("losing");
    let mut job = baseline()?;
    // Five winners and twenty-five losses, with both outcomes represented
    // before the minimum sample size. Every eligible Kelly estimate is zero.
    for (i, exit) in job.data.bars.iter_mut().skip(2).step_by(3).enumerate() {
        exit.open = if i % 6 == 0 { 105. } else { 98. };
    }
    let summary = backtest::run(&job, dir.path(), &report, None, |_, _| Ok(()))?;
    assert_eq!((summary.closed_trades, summary.wins), (30, 5));
    job.basis = Some(backtest::basis(&report, "losing".into())?);
    for method in [
        Sizing::Historical {
            fraction: 0.5,
            min_trades: 20,
        },
        Sizing::Settled {
            fraction: 0.5,
            min_trades: 20,
        },
    ] {
        job.strategy.sizing = method;
        let plan = job.compile()?;
        let mut engine = Engine::new(&job, &plan);
        let mut eligible = 0;
        for bar in &job.data.bars {
            let step = replay_step(&mut engine, &job, &plan, *bar)?;
            if let Some(estimate) = step.signal.and_then(|s| s.estimate)
                && estimate.closed >= 20
            {
                assert_eq!(estimate.share, Some(0.));
                eligible += 1;
            }
        }
        assert_eq!(eligible, 10);
        assert_eq!(engine.orders, 0);
        assert_eq!(engine.account.stats.fills, 0);
    }
    Ok(())
}

#[test]
fn continuation_keeps_the_same_trade_history_and_strict_visibility() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let job = baseline()?;
    let mut head = job.clone();
    head.data.bars.truncate(41);
    let start = dir.join("start");
    let full = dir.join("full");
    let extended = dir.join("extended");
    backtest::run(&head, dir, &start, None, |_, _| Ok(()))?;
    backtest::run(&job, dir, &full, None, |_, _| Ok(()))?;
    backtest::run(&job, dir, &extended, Some(&start), |_, _| Ok(()))?;
    let a = backtest::basis(&full, "report".into())?;
    let b = backtest::basis(&extended, "report".into())?;
    assert_eq!(a, b);
    assert!(a.before(job.data.bars[2].visible()).is_none());
    assert_eq!(a.before(job.data.bars[3].visible()).unwrap().count(), 1);
    Ok(())
}
