use anyhow::Result;
use quantxzemo::{
    config::Job,
    domain::{Bar, Instrument, decode},
    exchange::public::Feed,
    market::{Event, archive, collector},
    storage::Store,
};
use tempfile::tempdir;

#[test]
fn public_feeds_are_causal_and_in_base_units() -> Result<()> {
    let mut instrument: Instrument = decode(include_bytes!("../examples/public/gate.json"))?;
    let expected = Bar {
        ts: 120,
        open: 11.,
        high: 14.,
        low: 10.,
        close: 13.,
        volume: 5.,
        ..Bar::default()
    };
    instrument.contract_size = 0.1;
    for (venue, raw) in [
        (
            "gate",
            r#"[{"t":60,"o":"11","h":"14","l":10,"c":13,"v":50}]"#,
        ),
        (
            "bitget",
            r#"{"code":"00000","data":[["60000",11,14,10,13,5,"65"]]}"#,
        ),
        (
            "binance",
            r#"[[60000,"11","14","10","13","5",119999,"65",5,0,0,"0"]]"#,
        ),
        (
            "okx",
            r#"{"code":"0","data":[["120000",13,14,12,14,50,5,70,"0"],["60000",11,14,10,13,50,5,65,"1"]]}"#,
        ),
    ] {
        instrument.exchange = venue.into();
        let feed = Feed::new(&instrument, 60)?;
        assert_eq!(feed.decode(raw.as_bytes(), 60, 180)?, [expected], "{venue}");
        assert!(feed.decode(raw.as_bytes(), 0, 60)?.is_empty());
        assert!(
            feed.decode(br#"{"code":"500","data":[]}"#, 60, 120)
                .is_err()
        );
        assert!(feed.url(60, 120).starts_with("https://"));
        if venue == "bitget" {
            assert!(
                feed.url(120, 180)
                    .contains("startTime=60000&endTime=180000")
            );
            let response =
                br#"{"code":"00000","data":[["60000",11,14,10,13,5],["120000",13,14,12,14,50]]}"#;
            assert_eq!(feed.decode(response, 60, 120)?, [expected]);
            assert_eq!(feed.decode(response, 120, 180)?[0].ts, 180);
        }
        assert!(Feed::new(&instrument, 70).is_err());
    }
    instrument.symbol = "eth_Usdt".into();
    assert!(Feed::new(&instrument, 60).is_err());
    Ok(())
}

#[tokio::test]
async fn active_cache_archives_and_public_events_round_trip() -> Result<()> {
    let dir = tempdir()?;
    let db = Store::open(dir.path()).await?;
    let instrument = decode(include_bytes!("../examples/public/gate.json"))?;
    let raw = include_bytes!("../examples/public/candles.json");
    let request = |n| collector::Request {
        instrument: &instrument,
        interval: 60,
        count: n,
        end: Some(1704067380),
        response: Some(raw),
    };
    assert!(collector::collect(&db, request(4)).await.is_err());
    assert!(archive::list(&db.public_archives())?.is_empty());
    let a = collector::collect(&db, request(3)).await?;
    let b = collector::collect(&db, request(3)).await?;
    assert_eq!(a.id, b.id);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM bars")
        .fetch_one(&db.market)
        .await?;
    assert_eq!(n, 3);
    let events: Vec<Event> = decode(include_bytes!("../examples/public/events.json"))?;
    assert_eq!(collector::publish_events(&db, &events).await?, 2);
    assert_eq!(collector::publish_events(&db, &events).await?, 0);
    assert!(collector::events(&db, 0, 1704067260).await?.is_empty());
    assert_eq!(collector::events(&db, 0, 1704067270).await?[0].score, 3.);
    Ok(())
}

#[test]
fn chart_paging_crosses_parquet_boundaries() -> Result<()> {
    let job: Job = decode(include_bytes!("../examples/rising.json"))?;
    let dir = tempdir()?;
    let bar = |i: i64| Bar {
        ts: i * 60,
        ..job.data.bars[0]
    };
    let meta = archive::create(
        dir.path(),
        &job.instrument,
        60,
        (1..=16500).map(|i| Ok(bar(i))),
    )?;
    let page = |before| archive::window(dir.path(), &meta.id, before, 3);
    assert_eq!(page(None)?, [bar(16498), bar(16499), bar(16500)]);
    assert_eq!(page(Some(8194 * 60))?, [bar(8191), bar(8192), bar(8193)]);
    assert_eq!(page(Some(8193 * 60 + 1))?, page(Some(8194 * 60))?);
    assert_eq!(page(Some(61))?, [bar(1)]);
    assert!(page(Some(-1))?.is_empty());
    Ok(())
}
