use super::*;
use crate::{
    market::OpenInterest,
    workbench::{interest::combine, tape::Source},
};
use chrono::Utc;
use std::{cell::RefCell, future::ready};

const SYMBOL: &str = "ETH_USDT";

fn provider() -> Provider {
    serde_json::from_value(json!({
        "name":"备用甲","venue":"binance","mode":"fallback","kind":"interest","symbols":[SYMBOL],
        "url":"https://market.example.com/oi?symbol={contract}&startTime={start_ms}&endTime={after_ms}&limit={limit}",
        "columns":{"time":"/ts","value":"/qty","symbol":"/symbol","exchange":"/exchange"}
    })).unwrap()
}

fn sample() -> Provider {
    Provider {
        kind: Kind::Snapshot,
        name: "独立快照".into(),
        url: "https://liquidvision.app/api/v1/oi".into(),
        columns: Some(
            serde_json::from_value(
                json!({"time":"/ts","value":"/oi","symbol":"/symbol","exchange":"/exchange"}),
            )
            .unwrap(),
        ),
        ..provider()
    }
}

fn window() -> public::Window<'static> {
    public::Window {
        symbol: SYMBOL,
        period: "5m",
        step: 300,
        start: 300,
        end: 600,
        limit: 2,
    }
}

async fn database() -> Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path()).await?;
    Ok((dir, db))
}

#[test]
fn followed_reports_keep_once_only_provenance_for_seed_and_new_pages() {
    let mut version = String::from("gate / 60s / abcdef123456");
    for tag in [
        " / OI-历史-1",
        " / OI-采样-8",
        " / OI-历史-1",
        " / OI-历史-800000",
    ] {
        merge_interest_tag(&mut version, tag);
    }
    assert_eq!(version, "gate / 60s / abcdef123456 / OI-采样-800009");
    let mut export = String::from("gate / 60s / 654321fedcba");
    merge_interest_tag(&mut export, &version);
    assert!(export.ends_with(" / OI-采样-800009"));
    assert!(crate::domain::valid_name(&export));
}

#[test]
fn empty_settings_keep_legacy_sources() {
    assert!(Config::default().validate().is_ok());
}

#[test]
fn templates_only_expand_after_fixed_origin_and_reject_credentials() -> Result<()> {
    let mut p = provider();
    p.validate()?;
    assert_eq!(
        window().url(&p)?,
        "https://market.example.com/oi?symbol=ETHUSDT&startTime=300000&endTime=600001&limit=2"
    );
    for host in [
        "http://api.example.org",
        "https://localhost",
        "https://127.0.0.1",
        "https://127.1",
        "https://0x7f000001",
        "https://2130706433",
        "https://[::1]",
        "https://account@api.example.org",
        "https://abc.local",
        "https://{contract}.example.org",
        "https://market.example.org:9999",
        "file://server",
        "https://api.example.org%2f@localhost",
        "https://api.example.org\\localhost",
    ] {
        p.url = format!("{host}/oi?s={{contract}}&start={{start_ms}}&end={{end_ms}}");
        assert!(p.validate().is_err(), "{host}");
    }
    for tail in [
        "&apiKey=abc",
        "&token=123",
        "&sig=123",
        "&access_token=x",
        "&password=y",
        "&foo={xyz}",
        "#fragment",
        "&q=https://public.example.org",
    ] {
        p.url = format!("{}{tail}", provider().url);
        assert!(p.validate().is_err(), "{tail}");
    }
    let mut mismatched = provider();
    mismatched.url = mismatched
        .url
        .replace("market.example.com", "api.gateio.ws");
    assert!(mismatched.validate().is_err());
    let mut p = sample();
    p.validate()?;
    p.columns.as_mut().unwrap().symbol.clear();
    assert!(p.validate().is_err());
    p.columns = provider().columns;
    assert!(p.validate().is_err());
    let mut p = sample();
    p.mode = Mode::Preferred;
    assert!(p.validate().is_err());
    p.mode = Mode::Fallback;
    p.columns = Some(serde_json::from_value(
        json!({"time":"/ts","value":"/oi_usd","symbol":"/symbol"}),
    )?);
    assert!(p.validate().is_err());
    Ok(())
}

#[test]
fn mapped_rows_enforce_identity_valid_ohlcv_and_the_requested_clock() -> Result<()> {
    let mut p = provider();
    let fields = p.columns.as_ref().unwrap();
    let point = |t: i64| json!({"ts":t,"qty":"1.25","exchange":"binance","symbol":"ETHUSDT"});
    let data = json!([point(600000),point(300000),{"symbol":"BTCUSDT","exchange":"binance"}]);
    let rows = fields.interest(&p, &window(), &data)?;
    assert_eq!(rows[0].value, 1.25);
    assert_eq!(rows[1].ts, 600);
    for invalid in [
        json!([point(300001)]),
        json!([point(301000)]),
        json!([point(900000)]),
        json!([point(300000), point(300000)]),
        json!([{"exchange":"gate","symbol":"ETHUSDT","ts":300000,"qty":1}]),
        json!([{"exchange":"binance","symbol":"ETHUSDT","ts":300000,"qty":"NaN"}]),
    ] {
        assert!(fields.interest(&p, &window(), &invalid).is_err());
    }
    p.kind = Kind::Candles;
    p.url.push_str("&interval={period}");
    p.columns = Some(serde_json::from_value(
        json!({"rows":"/data","time":"/0","open_time":true,"unit":"seconds",
        "open":"/1","high":"/2","low":"/3","close":"/4","volume":"/5"}),
    )?);
    p.validate()?;
    let c = p.columns.as_ref().unwrap();
    let bars = c.candles(
        &p,
        &window(),
        &json!({"data":[[300,"10","13","9","11",1.5]]}),
    )?;
    assert_eq!(bars[0].ts, 600);
    assert_eq!(bars[0].volume, 1.5);
    assert!(
        c.candles(&p, &window(), &json!({"data":[[300,10,9,8,11,1]]}))
            .is_err()
    );
    assert!(
        c.candles(&p, &window(), &json!({"data":[[600,10,13,8,11,1]]}))
            .is_err()
    );
    Ok(())
}

#[test]
fn snapshot_rejects_stale_future_mismatched_and_ambiguous_rows() -> Result<()> {
    let p = sample();
    p.validate()?;
    let read = |rows: Value| {
        p.columns
            .as_ref()
            .unwrap()
            .snapshot(&p, SYMBOL, &rows, 600000)
    };
    let row = json!({"exchange":"binance","symbol":"ETHUSDT","ts":570000,"oi":100,"age_s":30});
    assert_eq!(read(json!([row]))?, (570000, 100.));
    for (k, v) in [
        ("symbol", json!("BTCUSDT")),
        ("exchange", json!("okx")),
        ("stale", json!(true)),
        ("ts", json!(601000)),
        ("ts", json!(479999)),
        ("age_s", json!(240)),
        ("oi", json!(-1)),
        ("oi", json!(0)),
    ] {
        let mut invalid = row.clone();
        invalid[k] = v;
        assert!(read(json!([invalid])).is_err(), "{k}");
    }
    assert!(read(json!([row, row])).is_err());
    Ok(())
}

#[tokio::test]
async fn gate_hscan_freezes_only_matching_oi_for_each_contract_and_rechecks_grants() -> Result<()> {
    use crate::workbench::{catalog::Catalog, replay::Research};
    let (_dir, db) = database().await?;
    let profiles = Catalog::default();
    let mut cfg = Config {
        providers: vec![sample()],
        connected: false,
    };
    assert!(cfg.save(&db, 0).await?);
    for (id, symbol) in [("HS-OI-ETH-N", SYMBOL), ("HS-OI-BTC-N", "BTC_USDT")] {
        let mut run = Research {
            market_sources: None,
            data_sources: None,
            aggregate_exchanges: Default::default(),
            profile: profiles.find(id).unwrap().clone(),
            revision: Some(profiles.revision),
            symbol: symbol.into(),
            exchange: "gate".into(),
            source: "public".into(),
            start: "2026-10-01".into(),
            end: "2026-10-02".into(),
            from: 1790812800,
            until: 1790899200,
            sample_seconds: 60,
            rolling_snapshot: false,
            signal_version: None,
            signal_source: None,
            runtime: None,
            playback: None,
            evaluation_ms: None,
            research_settings: Default::default(),
        };
        assert!(run.compile()?.0.library.uses_open_interest());
        assert!(Plan::research(&db, &run, false).await?.binding().is_none());
        if symbol == SYMBOL {
            let mut price = provider();
            price.kind = Kind::Candles;
            price.url.push_str("&interval={period}");
            price.columns = None;
            price.validate()?;
            let channels = Config {
                providers: vec![price, sample()],
                connected: true,
            };
            let mut backfill = run.clone();
            backfill.profile["backfill_exchanges"] = json!(["binance", "okx"]);
            let selected = Plan::for_config(&db, &backfill, false, &channels)?
                .binding()
                .unwrap();
            assert_eq!(selected.names, ["备用甲"]);
            assert!(!selected.sampled);
            assert!(
                Plan::for_config(&db, &backfill, true, &channels)?
                    .binding()
                    .is_none()
            );
            backfill.profile["backfill_exchanges"] = json!([]);
            assert!(
                Plan::for_config(&db, &backfill, false, &channels)?
                    .binding()
                    .is_none()
            );
            backfill.exchange = "binance".into();
            backfill.profile["backfill_exchanges"] = json!(["okx", "gate"]);
            backfill.select_daily_history(1791899200)?;
            assert!(!backfill.binance_daily());
        }
        run.aggregate_exchanges.insert(Venue::Binance);
        let original = run.key()?;
        let mut independent = run.clone();
        independent.aggregate_exchanges.clear();
        independent.data_sources = Some(serde_json::from_value(serde_json::json!({
            "price":{"mode":"custom","exchanges":["okx","bitget"]},
            "volume":{"mode":"custom","exchanges":["gate"]},
            "open_interest":{"mode":"custom","exchanges":["binance"]}
        }))?);
        assert_ne!(independent.key()?, original);
        let selection = independent.selected()?;
        assert_eq!(selection.open_interest, [Venue::Binance].into());
        assert_eq!(selection.price, [Venue::Bitget, Venue::Okx].into());
        assert_eq!(selection.volume, [Venue::Gate].into());
        independent.bind_exchange("bitget".to_string())?;
        assert_eq!(selection, independent.selected()?);
        assert_eq!(
            Plan::research(&db, &independent, false)
                .await?
                .binding()
                .is_some(),
            symbol == SYMBOL
        );
        independent.data_sources.as_mut().unwrap().open_interest = None;
        assert!(
            Plan::research(&db, &independent, false)
                .await?
                .binding()
                .is_none()
        );
        independent.sample_seconds = 10;
        assert!(independent.compile().is_err());
        let plan = Plan::research(&db, &run, false).await?;
        assert_eq!(plan.binding().is_some(), symbol == SYMBOL);
        assert!(Plan::research(&db, &run, true).await?.binding().is_none());
        assert_eq!(run.signal_exchange(), "gate");
        if symbol != SYMBOL {
            continue;
        }
        run.market_sources = plan.binding();
        assert_ne!(run.key()?, original);
        assert!(!serde_json::to_string(&run.market_sources)?.contains("https://"));
        assert!(Plan::pinned(&db, &run, true).await.is_err());
        cfg.connected = true;
        assert!(cfg.save(&db, 1).await?);
        let running = Plan::pinned(&db, &run, true).await?;
        cfg.providers[0].mode = Mode::Disabled;
        assert!(cfg.save(&db, 2).await?);
        assert!(Plan::pinned(&db, &run, true).await.is_err());
        assert!(Plan::pinned(&db, &run, false).await.is_err());
        running
            .scope(async {
                assert!(configured(Venue::Binance, SYMBOL, true));
                assert!(!configured(Venue::Gate, SYMBOL, true));
                assert!(!configured(Venue::Binance, SYMBOL, false));
            })
            .await;
        cfg.connected = false;
        cfg.providers[0].mode = Mode::Fallback;
        assert!(cfg.save(&db, 3).await?);
    }
    Ok(())
}

#[tokio::test]
async fn new_revisions_isolate_caches_and_leave_active_readers_unchanged() -> Result<()> {
    let (_dir, db) = database().await?;
    let cfg = Config {
        providers: vec![provider()],
        connected: false,
    };
    assert!(cfg.save(&db, 0).await?);
    assert!(!Config::default().save(&db, 0).await?);
    let before = Plan::chart(&db).await?;
    assert!(
        Plan::select(&db, cfg.clone(), true, |_| true)?
            .binding()
            .is_none()
    );
    assert!(Config::default().save(&db, 1).await?);
    let after = Plan::chart(&db).await?;
    assert!(after.binding().is_none());
    assert_ne!(before.binding(), after.binding());
    let read = || async { cache_key("legacy".into()) };
    let (prior, next) = tokio::join!(before.scope(read()), after.scope(read()));
    assert_ne!(prior?, "legacy");
    assert_eq!(next?, "legacy");
    let mut cfg = cfg;
    cfg.connected = true;
    cfg.providers[0].kind = Kind::Contracts;
    cfg.providers[0].url = "https://example.org/metadata".into();
    cfg.providers[0].columns = None;
    assert!(cfg.save(&db, 2).await?);
    assert!(Plan::select(&db, cfg, true, |_| true)?.binding().is_none());
    Ok(())
}

#[tokio::test]
async fn ordered_chain_skips_wrong_venue_symbol_and_channel_and_handles_partial_pages() -> Result<()>
{
    let (_dir, db) = database().await?;
    let mut providers = vec![provider()];
    for (label, venue, symbol) in [
        ("优先", Venue::Binance, SYMBOL),
        ("错币种", Venue::Binance, "BTC_USDT"),
        ("错交易所", Venue::Gate, SYMBOL),
    ] {
        providers.push(Provider {
            name: label.into(),
            venue,
            symbols: vec![symbol.to_owned()],
            mode: Mode::Preferred,
            url: format!("{}&n={}", provider().url, providers.len()),
            ..provider()
        });
    }
    let config = Config {
        providers,
        connected: true,
    };
    config.validate()?;
    let plan = Plan::select(&db, config, true, |_| true)?;
    let calls = RefCell::new(Vec::new());
    let custom = |_: Arc<Selected>, p: Provider| {
        calls.borrow_mut().push(p.name);
        ready(Ok(if p.mode == Mode::Preferred { 1 } else { 2 }))
    };
    let native = async {
        calls.borrow_mut().push("原生".into());
        Err(anyhow::anyhow!("HTTP 451"))
    };
    let result = plan
        .scope(route::chain(
            Venue::Binance,
            SYMBOL,
            Kind::Interest,
            native,
            custom,
            |v| *v == 2,
        ))
        .await?;
    assert_eq!(result, 2);
    assert_eq!(*calls.borrow(), vec!["优先", "原生", "备用甲"]);
    let ok = plan
        .scope(route::chain(
            Venue::Binance,
            SYMBOL,
            Kind::Candles,
            ready(Ok(4)),
            custom,
            |_| true,
        ))
        .await?;
    assert_eq!(ok, 4);
    assert_eq!(calls.borrow().len(), 3);
    Ok(())
}

#[tokio::test]
async fn missing_native_451_uses_only_pre_boundary_samples_and_never_partial_sums() -> Result<()> {
    let (_dir, db) = database().await?;
    let p = sample();
    Config {
        providers: vec![p.clone()],
        connected: false,
    }
    .save(&db, 0)
    .await?;
    let plan = Plan::chart(&db).await?;
    let hi = Utc::now().timestamp() / 300 * 300;
    let lo = hi - 300;
    let put = |at: i64, value: f64| {
        observe::put_snapshot(&db, &p, SYMBOL, at * 1000 - 30000, at * 1000 - 10000, value)
    };
    put(lo, 120.).await?;
    let failed = || ready(Err(anyhow::anyhow!("HTTP 451")));
    let read = || plan.scope(interest(Venue::Binance, SYMBOL, lo, hi, failed()));
    assert!(read().await.is_err());
    put(hi, 160.).await?;
    observe::put_snapshot(&db, &p, SYMBOL, hi * 1000 - 60000, hi * 1000 - 1000, 900.).await?;
    assert!(
        observe::put_snapshot(&db, &p, SYMBOL, hi * 1000 - 150000, hi * 1000 - 5000, 77.)
            .await
            .is_err()
    );
    let rows = read().await?;
    let tag = plan.interest_tag().unwrap();
    assert!(crate::domain::valid_name(&format!(
        "binance / 300s / 123456789abc{tag}"
    )));
    assert!(
        plan.binding()
            .unwrap()
            .used_interest(&tag)
            .unwrap()
            .contains("收盘前采样")
    );
    assert_eq!(rows[1].value, 160.);
    let point = |t, value| OpenInterest {
        ts: t,
        value,
        visible_at: None,
    };
    let mut gate = vec![point(lo, 10.), point(hi, 20.), point(hi + 300, 40.)];
    combine(&mut gate, &rows)?;
    assert_eq!(gate, vec![point(lo, 130.), point(hi, 180.)]);
    assert!(
        plan.scope(interest(Venue::Gate, SYMBOL, lo, hi, failed()))
            .await
            .is_err()
    );
    let partial = vec![point(lo, 122.)];
    let next_plan = Plan::chart(&db).await?;
    let waiting = next_plan
        .scope(interest(
            Venue::Binance,
            SYMBOL,
            lo,
            hi,
            ready(Ok(partial.clone())),
        ))
        .await?;
    assert_eq!(waiting, partial);
    assert!(next_plan.interest_tag().is_none());
    let checks = test_read::comparisons(&next_plan, SYMBOL, hi, Some(128.)).await;
    assert_eq!(checks[0]["used"], false);
    assert_eq!(checks[0]["age_ms"], 30_000);
    assert_eq!(checks[0]["value"], 160.);
    assert_eq!(checks[0]["difference_pct"], 25.);
    let used = test_read::comparisons(&plan, SYMBOL, hi, Some(160.)).await;
    assert_eq!(used[0]["used"], true);
    assert!(used[0].get("difference_pct").is_none());
    let absent = test_read::comparisons(&plan, SYMBOL, lo - 300, None).await;
    assert!(absent[0].get("value").is_none());
    let exact = vec![point(lo, 122.), point(hi, 170.)];
    assert_eq!(
        plan.scope(interest(
            Venue::Binance,
            SYMBOL,
            lo,
            hi,
            ready(Ok(exact.clone()))
        ))
        .await?,
        exact
    );
    Ok(())
}

#[tokio::test]
async fn closed_stream_requires_all_minutes_before_aggregation() -> Result<()> {
    let (_dir, db) = database().await?;
    let p = Provider {
        kind: Kind::Stream,
        columns: None,
        url: public::BINANCE_STREAM.to_owned(),
        mode: Mode::Preferred,
        ..provider()
    };
    Config {
        providers: vec![p.clone()],
        connected: false,
    }
    .save(&db, 0)
    .await?;
    let plan = Plan::chart(&db).await?;
    let inst = Source::Sample.instrument("binance", SYMBOL).await?;
    let feed = crate::exchange::public::Feed::new(&inst, 300)?;
    let end = Utc::now().timestamp() / 300 * 300;
    let get = || {
        plan.scope(candles(
            &feed,
            &inst,
            300,
            end - 300,
            end,
            ready(Err(anyhow::anyhow!("HTTP 451"))),
        ))
    };
    for i in [0, 1, 3, 4, 2] {
        let t = end - 240 + i * 60;
        let bar = crate::domain::Bar {
            ts: t,
            open: 10.,
            high: 20.,
            low: 9.,
            close: 11. + i as f64,
            volume: 5.,
            ..Default::default()
        };
        sqlx::query("INSERT INTO feed_observations VALUES(?,?,60,?,?,?,?)")
            .bind(p.id()?)
            .bind(SYMBOL)
            .bind(t)
            .bind(t * 1000)
            .bind(t * 1000)
            .bind(Json(bar))
            .execute(&db.market)
            .await?;
        if i == 4 {
            assert!(get().await.is_err())
        }
    }
    let bars = get().await?;
    assert_eq!(bars.len(), 1);
    assert_eq!((bars[0].ts, bars[0].close, bars[0].volume), (end, 15., 25.));
    Ok(())
}
