//! End-to-end synthetic decision tapes. No credentials, network or external model.
use anyhow::Result;
use quantxzemo::{
    backtest::{
        Summary,
        calibrated::{run, snapshot},
        verify,
    },
    strategy::{Plan, layers::Profile},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const T: i64 = 1_704_067_200;
const LAST: i64 = T + 10800;
fn fixture() -> Profile {
    serde_json::from_str(include_str!("fixtures/calibrated.json")).unwrap()
}
fn signal(id: i64, at: i64, side: i8) -> Value {
    json!({
        "entry":{"id":id,"side":side,"at":at,"quote":100.,"mark":100.,"atr":1.,"features":{"edge":1.}},
        "stop_at":at,"stop":100.-12.*f64::from(side),"units":10,"releases":[{"at":at+480,"cumulative":10}]
    })
}
fn bytes(rows: impl IntoIterator<Item = f64>) -> Vec<u8> {
    rows.into_iter().flat_map(f64::to_le_bytes).collect()
}
fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
struct Case {
    root: TempDir,
    p: Profile,
    signals: Vec<Value>,
    empty: Vec<bool>,
    quotes: Vec<f64>,
    marks: Vec<f64>,
    trades: Vec<f64>,
    funding: Vec<f64>,
    coverage: Vec<u8>,
}
impl Case {
    fn new(side: i8) -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            p: fixture(),
            signals: vec![signal(1, T + 120, side)],
            empty: vec![false; 181],
            quotes: vec![100.; 181],
            marks: vec![100.; 181],
            trades: vec![],
            funding: vec![],
            coverage: vec![1; 180],
        }
    }
    fn dir(&self) -> &Path {
        self.root.path()
    }
    fn out(&self) -> PathBuf {
        self.dir().join("result")
    }
    fn price(&mut self, i: usize, price: f64) {
        self.quotes[i] = price;
        self.marks[i] = price;
    }
    fn print(&mut self, secs: f64, price: f64, lots: f64) {
        self.trades.extend([(T as f64 + secs) * 1e6, price, lots]);
    }
    fn seal(&mut self) {
        let mut files = json!({});
        let mut put = |name: &str, data: &[u8]| {
            fs::write(self.dir().join(name), data).unwrap();
            files[name] = json!(sha(data));
        };
        put("signals.json", &serde_json::to_vec(&self.signals).unwrap());
        put(
            "bars.bin",
            &bytes(self.quotes.iter().enumerate().flat_map(|(i, &close)| {
                let t = T as f64 + 60. * i as f64;
                if self.empty[i] {
                    return [t, close, t, close, close, close, 0.];
                }
                let open = self.quotes[i.saturating_sub(1)];
                [
                    t,
                    close,
                    t - 60.,
                    open,
                    open.max(close) + 0.5,
                    open.min(close) - 0.5,
                    24.,
                ]
            })),
        );
        put(
            "marks.bin",
            &bytes(
                self.marks
                    .iter()
                    .enumerate()
                    .flat_map(|(i, &p)| [T as f64 + 60. * i as f64, p]),
            ),
        );
        put("coverage.bin", &self.coverage);
        put("funding.bin", &bytes(self.funding.iter().copied()));
        put("trades.bin", &bytes(self.trades.iter().copied()));
        let manifest=serde_json::to_vec(&json!({"version":1,"venue":"gate","symbol":"ETH_USDT","interval":60,"start":T,"until":LAST,"files":files})).unwrap();
        fs::write(self.dir().join("manifest.json"), &manifest).unwrap();
        self.p.execution_modules.calibrated.archive = sha(&manifest);
    }
    fn replay(&self, from: i64, until: i64) -> Result<Summary> {
        let job = snapshot(&self.p, from, until)?;
        let result = run(&job, self.dir(), &self.out(), |n, total| {
            assert!(n <= total);
            Ok(())
        })?;
        verify(&self.out())?;
        Ok(result)
    }
    fn full(&mut self) -> Summary {
        self.seal();
        self.replay(T, LAST).unwrap()
    }
    fn rows(&self) -> Vec<Value> {
        fs::read_to_string(self.out().join("execution.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}
fn changes(v: &Value) -> Vec<i64> {
    v["trade"]["legs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["change"].as_i64().unwrap())
        .collect()
}

#[test]
fn flat_intervals_advance_every_close_through_empty_samples() {
    let mut c = Case::new(1);
    c.signals = vec![signal(1, T + 120, 1), signal(2, T + 7200, -1)];
    // Several long idle periods. The second signal is followed by a
    // tradable interval. No fill can use the idle spans or their old quote.
    c.empty[15..120].fill(true);
    c.empty[140..].fill(true);
    let summary = c.full();
    assert_eq!(summary.samples, 180);
    assert_eq!(summary.closed_trades, 2);
    assert_eq!(c.rows().len(), 2);
    for row in c.rows() {
        for leg in row["trade"]["legs"].as_array().unwrap() {
            let t = leg["at"].as_f64().unwrap() - T as f64;
            assert!(
                t < 14. * 60. || (120. * 60. ..139. * 60.).contains(&t),
                "{leg:?}"
            );
        }
    }
    let mut quiet = Case::new(1);
    quiet.signals.clear();
    quiet.empty[1..].fill(true);
    let summary = quiet.full();
    assert_eq!((summary.samples, summary.fills), (180, 0));
    assert_eq!(summary.capital, summary.equity);
}

#[test]
fn hedged_clock_never_jumps_over_a_confirmed_empty_range() {
    // Hedge mode routes through the chronological portfolio clock. Its
    // idle slots must be contiguous on both legs even without a next signal.
    for quiet in [false, true] {
        let mut c = Case::new(1);
        c.p.execution_modules.hedge = true;
        if quiet {
            c.signals.clear();
            c.empty[1..].fill(true);
        } else {
            c.signals.push(signal(2, T + 7200, -1));
            c.empty[15..120].fill(true);
            c.empty[140..].fill(true);
        }
        let summary = c.full();
        assert_eq!(summary.samples, 180);
        if quiet {
            assert_eq!(summary.fills, 0);
            assert_eq!(summary.capital, summary.equity);
        } else {
            assert_eq!((summary.closed_trades, summary.fills), (2, 4));
        }
    }
}

#[test]
fn both_directions_reprice_from_the_first_fill_and_share_one_budget() {
    for side in [-1, 1] {
        let mut c = Case::new(side);
        let sign = f64::from(side);
        for i in 3..=10 {
            let adverse = if i == 3 { 2.25 } else { 4.25 };
            c.price(i, 100. - sign * adverse);
        }
        c.signals[0]["releases"] =
            json!([{"at":T+480,"cumulative":4},{"at":T+600,"cumulative":10}]);
        let s = c.full();
        let r = &c.rows()[0];
        assert_eq!(changes(r), [4, 3, 2, -3, -6]);
        assert_eq!(r["trade"]["legs"][2]["at"], (T + 240) as f64);
        assert_eq!(r["trade"]["target_bps"], 70.);
        assert_eq!(r["trade"]["tags"], json!(["positive"]));
        assert_eq!((s.closed_trades, s.fills), (1, 5));
        assert!((s.equity - s.capital - s.realized + s.fees + s.funding).abs() < 1e-9);
        assert!(s.fees > 0. && s.max_drawdown_pct > 0.);
    }
}
#[test]
fn skipped_or_rejected_first_layer_never_opens_deep_layer() {
    for stop in [false, true] {
        let mut c = Case::new(1);
        for i in 3..=10 {
            c.price(i, 95.);
        }
        if stop {
            c.signals[0]["stop"] = json!(96.);
        } else {
            c.p.execution_modules.entry_rules[0].set.add_lots = Some(0);
        }
        let s = c.full();
        assert_eq!(s.fills, 2);
        assert_eq!(changes(&c.rows()[0]), [4, -4]);
    }
}

#[test]
fn settled_funding_moves_passive_target_and_resets_posting_clock() {
    let mut c = Case::new(1);
    let p = &mut c.p.execution_modules.protection;
    p.pilot_bps = 15.;
    p.relax_secs = 0;
    c.funding = vec![(T + 180) as f64, 0.75];
    c.price(3, 104.);
    c.price(4, 104.);
    c.price(5, 90.);
    let s = c.full();
    let r = &c.rows()[0]["trade"];
    assert_eq!(r["limit"]["posted"], (T + 180) as f64);
    assert_eq!(r["limit"]["at"], (T + 240) as f64);
    assert!(r["limit"]["price"].as_f64().unwrap() > 101.25);
    assert_eq!(s.funding, 3.);
    assert!(s.equity >= s.capital + 2.);
    assert_eq!(r["tags"], json!(["positive"]));
    assert_eq!(s.fills, 2);
}

#[test]
fn fractional_receipts_are_aggregated_and_do_not_spend_the_same_print_again() {
    let mut c = Case::new(1);
    c.p.execution_modules.costs.allow_open_fallback = false;
    c.print(120.125, 99., 1.);
    c.print(120.2, 101., 3.);
    c.print(600., 100., 4.);
    let s = c.full();
    let rows = c.rows();
    let first = &rows[0]["trade"]["legs"][0];
    assert_eq!(first["at"], T as f64 + 120.2);
    assert_eq!(first["value"], 402.);
    assert_eq!(first["fallback"], false);
    assert!((s.realized + 2.).abs() < 1e-10);
}
#[test]
fn window_with_missing_or_inadequate_prints_must_not_silently_substitute_prices() {
    for missing in [true, false] {
        let mut c = Case::new(1);
        c.p.execution_modules.costs.allow_open_fallback = false;
        c.print(120., 99., if missing { 10. } else { 1. });
        c.print(600., 100., 10.);
        if missing {
            c.coverage[2] = 0;
        }
        c.seal();
        assert!(c.replay(T, LAST).is_err());
        assert!(!c.out().exists());
    }
}
#[test]
fn ending_early_does_not_materialize_a_future_reduction() {
    let mut c = Case::new(1);
    c.price(6, 90.);
    c.seal();
    let s = c.replay(T, T + 300).unwrap();
    assert_eq!((s.long_lots, s.closed_trades, s.fills), (4, 0, 1));
    assert_eq!(changes(&c.rows()[0]), [4]);
    assert_eq!(c.rows()[0]["open_lots"], 4);
    let mut late = Case::new(1);
    late.seal();
    let s = late.replay(T + 180, LAST).unwrap();
    assert_eq!((s.signals, s.fills), (0, 0));
    assert!(late.rows().is_empty());
}
#[test]
fn daily_limit_skips_only_new_entries_and_ledger_is_sealed() {
    let mut c = Case::new(1);
    c.signals.push(signal(2, T + 720, -1));
    c.signals.push(signal(3, T + 1440, 1));
    let s = c.full();
    assert_eq!((s.closed_trades, s.signals), (2, 3));
    assert_eq!(c.rows().len(), 2);
    fs::write(c.out().join("execution.jsonl"), "{}\n").unwrap();
    assert!(verify(&c.out()).is_err());
}
#[test]
fn reference_stops_and_add_rules_cannot_leak_into_entry_formulas() {
    let mut p = fixture();
    let s = snapshot(&p, T, LAST).unwrap();
    assert!(Plan::compile(&s.strategy).is_err());
    assert!(snapshot(&p, T + 1, LAST).is_err());
    assert!(snapshot(&p, T - 60, LAST).is_err());
    assert!(snapshot(&p, T, LAST + 60).is_err());
    for expr in [
        "stop > 0",
        "adverse_bps < 0",
        "positive",
        "widen",
        "release > 0",
        "exit_price",
    ] {
        p.execution_modules.entry_rules[0].when = expr.into();
        assert!(p.validate().is_err(), "{expr}");
    }
    p = fixture();
    p.execution_modules.pullback_rules[0].set.pilot_lots = Some(1);
    assert!(p.validate().is_err());
    p = fixture();
    p.execution_modules.allocation.deep_pullback = Some(0.01);
    assert!(p.validate().is_err());
}
#[test]
fn reject_modified_inputs_duplicates_missing_features_and_reversed_events() {
    for key in [
        "bars.bin",
        "signals.json",
        "coverage.bin",
        "manifest.json",
        "marks.bin",
        "trades.bin",
        "funding.bin",
    ] {
        let mut c = Case::new(1);
        c.seal();
        fs::write(c.dir().join(key), [42u8]).unwrap();
        assert!(c.replay(T, LAST).is_err(), "{key}");
    }
    for i in 0..4 {
        let mut c = Case::new(1);
        match i {
            0 => c.signals.push(signal(1, T + 800, -1)),
            1 => c.signals[0]["entry"]["features"] = json!({}),
            2 => {
                c.signals[0]["releases"] =
                    json!([{"at":T+480,"cumulative":4},{"at":T+300,"cumulative":10}])
            }
            _ => c.signals.push(signal(2, T + 300, -1)),
        }
        c.seal();
        assert!(c.replay(T, LAST).is_err());
    }
}

#[test]
fn a_pending_reference_is_legal_only_at_the_end_and_is_not_force_closed() {
    let mut c = Case::new(-1);
    c.signals[0]["unfinished"] = json!(true);
    c.signals[0]["releases"] = json!([]);
    let s = c.full();
    assert_eq!((s.short_lots, s.closed_trades, s.fills), (4, 0, 1));
    let mut bad = Case::new(-1);
    bad.signals = c.signals;
    bad.signals.push(signal(2, T + 900, 1));
    bad.seal();
    assert!(bad.replay(T, LAST).is_err());
}

#[test]
fn deferral_is_bounded_by_time_adverse_movement_and_the_next_signal() {
    for (next, adverse, delay) in [(false, false, 240), (true, false, 120), (false, true, 60)] {
        let mut c = Case::new(1);
        c.p.execution_modules.protection.defer = Some(
            serde_json::from_value(json!({
                "lower_bps":-40,"upper_bps":40,"target_bps":100,"max_secs":240,"adverse_bps":30
            }))
            .unwrap(),
        );
        if next {
            c.signals.push(signal(2, T + 720, -1));
        }
        if adverse {
            c.price(11, 99.);
        }
        c.full();
        let r = &c.rows()[0]["trade"];
        assert_eq!(r["deferred"], true);
        assert_eq!(r["legs"][1]["at"], (T + 600 + delay) as f64);
    }
}

#[test]
fn liquidation_precedes_a_later_receipt_and_cannot_revive_the_position() {
    let mut c = Case::new(-1);
    c.marks[4] = 400.;
    c.signals.push(signal(2, T + 720, 1));
    let s = c.full();
    assert_eq!((s.maintenance_calls, s.closed_trades, s.fills), (1, 1, 2));
    assert_eq!(s.equity, 0.);
    assert_eq!(c.rows()[0]["trade"]["legs"][1]["at"], (T + 240) as f64);
    assert_eq!(c.rows()[0]["trade"]["liquidated"], true);
}

#[test]
fn a_short_budget_does_not_multiply_the_risk_by_the_number_of_layers() {
    let mut c = Case::new(1);
    c.p.execution_modules.allocation.budget = 50.;
    for i in 3..=10 {
        c.price(i, 95.);
    }
    let s = c.full();
    assert_eq!(s.fills, 2);
    assert_eq!(changes(&c.rows()[0]), [4, -4]);
}

#[test]
fn a_stale_signal_is_not_promoted_after_its_release_or_a_pending_partial_exit() {
    let mut c = Case::new(1);
    c.p.execution_modules.costs.simulation.latency_secs = 90;
    c.signals[0]["releases"] = json!([{"at":T+180,"cumulative":10}]);
    let s = c.full();
    assert_eq!((s.signals, s.fills), (1, 0));
    let mut c = Case::new(1);
    c.signals[0]["releases"] = json!([{"at":T+180,"cumulative":1},{"at":T+600,"cumulative":10}]);
    for i in 3..=10 {
        c.price(i, 95.);
    }
    c.full();
    assert_eq!(changes(&c.rows()[0]), [4, -4]);
}

#[test]
fn postponing_the_observable_stop_does_not_change_pilot_sizing() {
    let mut c = Case::new(1);
    c.signals[0]["stop_at"] = json!(T + 360);
    for i in 3..=10 {
        c.price(i, 95.);
    }
    c.full();
    let row = &c.rows()[0];
    assert_eq!(row["trade"]["legs"][0]["change"], 4);
    assert_eq!(row["trade"]["legs"][1]["at"], (T + 420) as f64);
}

#[test]
fn editor_exports_and_local_documents_keep_the_same_typed_profile() {
    let p = fixture();
    let mut exported = json!({"format":"gatequant.profile.v1","profile":p});
    for doc in [&exported, &exported["profile"]] {
        let row = Profile::from_document(&serde_json::to_vec(doc).unwrap()).unwrap();
        row.validate().unwrap();
        assert_eq!(serde_json::to_value(row).unwrap(), exported["profile"]);
    }
    exported["profile"]["extra"] = json!(true);
    assert!(Profile::from_document(&serde_json::to_vec(&exported).unwrap()).is_err());
}

#[path = "support/http.rs"]
mod http;

#[tokio::test]
async fn imported_signals_survive_queue_completion_and_restore() -> Result<()> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use http::{account, call};
    use quantxzemo::{
        api, jobs,
        storage::{Store, backup},
    };
    use tower::ServiceExt;

    let mut case = Case::new(1);
    case.seal();
    let data = case.dir().join("server");
    let db = Store::open(&data).await?;
    let app = api::router(db.clone(), case.dir().join("web"));
    let (cookie, workspace) = account(&app, "researcher").await;
    let (second, _) = account(&app, "neighbor").await;
    let archive = &case.p.execution_modules.calibrated.archive;
    let folder = Path::new("workspaces")
        .join(&workspace)
        .join("signals")
        .join(archive);
    let status = format!("/api/desk/calibrated/{archive}");
    let root = "/api/desk/profiles";
    let revision = &call(&app, &cookie, "GET", root, Value::Null).await.1["revision"];
    let (code, saved) = call(
        &app,
        &cookie,
        "POST",
        &format!("{root}/save"),
        json!({"revision":revision,"profile":case.p,"create_only":true}),
    )
    .await;
    assert_eq!(code, 200, "{saved}");
    let request = json!({"revision":saved["revision"],"strategy_id":case.p.id,
        "symbol":"ETH_USDT","exchange":"gate","start":"2024-01-01","end":"2024-01-01T03:00",
        "sample_seconds":60,"all_history":true});
    let endpoint = "/api/desk/backtest";
    assert!(
        call(&app, &cookie, "POST", endpoint, request.clone())
            .await
            .0
            .is_client_error()
    );

    let parts = [
        "manifest.json",
        "signals.json",
        "bars.bin",
        "marks.bin",
        "funding.bin",
        "trades.bin",
        "coverage.bin",
    ]
    .map(|name| fs::read(case.dir().join(name)).unwrap());
    let head =
        serde_json::to_vec(&json!({"profile":case.p,"sizes":parts.each_ref().map(Vec::len)}))?;
    let mut body = (head.len() as u32).to_le_bytes().to_vec();
    body.extend(head);
    body.extend(parts.into_iter().flatten());
    let upload = |bytes: Vec<u8>| {
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/desk/calibrated")
                .header("cookie", &cookie)
                .header("x-quantxzemo", "1")
                .header("content-length", bytes.len())
                .header("content-type", "application/octet-stream")
                .body(Body::from(bytes))
                .unwrap(),
        )
    };
    let mut damaged = body.clone();
    *damaged.last_mut().unwrap() ^= 1;
    assert!(upload(damaged).await?.status().is_client_error());
    assert!(!data.join(&folder).exists());
    let response = upload(body).await?;
    let code = response.status();
    let text = to_bytes(response.into_body(), 16384).await?;
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&text));
    for (who, ready) in [(&cookie, true), (&second, false)] {
        assert_eq!(
            call(&app, who, "GET", &status, Value::Null).await.1["ready"],
            ready
        );
    }
    let (code, job) = call(&app, &cookie, "POST", endpoint, request).await;
    assert_eq!(code, 200, "{job}");
    let queued = case.dir().join("queued");
    backup::create(&data, &queued).await?;
    assert!(jobs::once(&db).await?);
    let path = format!("/api/desk/job/status?id={}", job["id"].as_str().unwrap());
    let result = call(&app, &cookie, "GET", &path, Value::Null).await.1;
    assert_eq!(result["status"], "done", "{result}");
    let copy = case.dir().join("completed");
    let clone = case.dir().join("restore");
    let manifest = backup::create(&data, &copy).await?;
    assert!(
        manifest
            .files
            .keys()
            .any(|s| s.ends_with("/execution.jsonl"))
    );
    backup::restore(&copy, &clone).await?;
    assert!(clone.join("TRADING_DISABLED").is_file());
    assert!(clone.join(&folder).join("bars.index").is_file());
    let output = case.dir().join("replayed");
    let summary = run(
        &snapshot(&case.p, T, LAST)?,
        &clone.join(&folder),
        &output,
        |_, _| Ok(()),
    )?;
    assert_eq!(summary.closed_trades, 1);
    verify(&output)?;
    let compact = case.dir().join("compact");
    let restored = case.dir().join("restored-results");
    let m = backup::compact_snapshot(&data, &compact, true).await?;
    assert!(m.is_compact());
    assert!(
        m.files
            .keys()
            .all(|key| !key.ends_with(".bin") && !key.ends_with("bars.index"))
    );
    assert!(m.files.keys().any(|key| key.ends_with("signals.json")));
    backup::restore(&compact, &restored).await?;
    assert!(!restored.join(&folder).exists());
    let record = restored
        .join("workspaces")
        .join(&workspace)
        .join("signal-records")
        .join(archive);
    assert_eq!(
        fs::read(record.join("signals.json"))?,
        fs::read(data.join(&folder).join("signals.json"))?
    );
    let restored_db = Store::open(&restored).await?;
    let restored_app = api::router(restored_db, case.dir().join("web"));
    let (new_cookie, original) = http::user_session(&restored_app, "researcher", "login").await;
    assert_eq!(original, workspace);
    let view = format!("/api/desk/job?id={}", job["id"].as_str().unwrap());
    let (status, before) = call(&app, &cookie, "GET", &view, Value::Null).await;
    assert_eq!(status, 200, "{before}");
    let (status, after) = call(&restored_app, &new_cookie, "GET", &view, Value::Null).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(after["result"]["archive_omitted"], true);
    assert!(
        after["result"]["order_fills"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    for key in [
        "order_fills",
        "daily_equity",
        "max_drawdown_pct",
        "net_pnl",
        "summary_csv",
    ] {
        assert_eq!(after["result"][key], before["result"][key], "{key}");
    }
    let again = case.dir().join("again");
    let repeated = backup::compact_snapshot(&restored, &again, true).await?;
    assert!(
        repeated
            .files
            .keys()
            .any(|key| key.ends_with("signals.json"))
    );
    fs::create_dir_all(restored.join(&folder))?;
    for file in fs::read_dir(data.join(&folder))? {
        let file = file?;
        fs::copy(file.path(), restored.join(&folder).join(file.file_name()))?;
    }
    let back = call(&restored_app, &new_cookie, "GET", &view, Value::Null)
        .await
        .1;
    assert_eq!(back["result"], before["result"]);
    backup::compact_snapshot(&restored, &case.dir().join("reimported"), true).await?;
    fs::write(data.join(&folder).join("signals.json"), b"[]")?;
    let bad = case.dir().join("bad");
    assert!(backup::create(&data, &bad).await.is_err());
    assert!(backup::compact_snapshot(&data, &bad, true).await.is_err());
    assert!(!bad.exists());
    Ok(())
}

#[test]
fn code_actions_size_the_pilot_from_the_current_signal_and_respect_the_ceiling() {
    // Leg deltas are signed increases/reductions in absolute lots on both sides.
    for (side, expected) in [(-1, 2), (1, 3)] {
        let mut c = Case::new(side);
        let first = &mut c.p.execution_modules.entry_rules[0];
        first.set.pilot_lots = None;
        first.compute.insert(
            "pilot_lots".into(),
            "IF(side > 0, FLOOR(order.principal/order.quote*0.3), order.leverage-1)".into(),
        );
        first.compute.insert(
            "plan_share".into(),
            "MIN(1, order.equity/order.principal)".into(),
        );
        first.when = "AND(edge > 0, order.mark == order.quote)".into();
        c.full();
        assert_eq!(changes(&c.rows()[0]), [expected, -expected]);
        let raw = serde_json::to_value(&c.p).unwrap();
        let catalog = quantxzemo::workbench::catalog::Catalog::default();
        let source = catalog.script_for(&raw).unwrap();
        assert!(source.contains("pilot_lots := IF("));
    }
}

#[test]
fn code_actions_reject_unavailable_fields_conflicts_and_unknown_outputs() {
    for (field, formula) in [
        ("pilot_lots", "side"),        // duplicate
        ("plan_share", "adverse_bps"), // available only at pullback
        ("plan_share", "future_exit"),
        ("plan_share", "1.5"), // outside budget
        ("plan_share", "1/0"),
        ("notional_limit", "1"),
    ] {
        let mut p = fixture();
        p.execution_modules.entry_rules[0]
            .compute
            .insert(field.into(), formula.into());
        assert!(p.validate().is_err(), "{field} {formula}");
    }
    let mut p = fixture();
    p.execution_modules.pullback_rules[0]
        .compute
        .insert("pilot_lots".into(), "1".into());
    assert!(p.validate().is_err());
}
