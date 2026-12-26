//! Chart-only replay. Its learner and journal live in a separate directory.
//! The execution bridge never opens them, even when the exchange can no
//! longer provide native-resolution history.
use super::{
    Access, BUCKET, Batch, Catalog, Head, Path, Source, Stamp, State, Store, Value, archive,
    decode, directions::Replayed, feed, fs, home, json, persist, profiles, write_json,
};
use crate::{
    domain::{Bar, Instrument},
    workbench::{calibration::historical, history::cache::Cache},
};
use anyhow::{Context, Result, ensure};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

const DAY: i64 = 86400;
const RETRY: i64 = 180;

fn next(holes: &[[i64; 2]], at: i64) -> Option<[i64; 2]> {
    holes.iter().copied().find(|w| w[1] > at)
}

fn retrying(dir: &Path, now: i64) -> bool {
    home::read(&dir.join("retry.json"), 1024)
        .ok()
        .and_then(|raw| decode::<i64>(&raw).ok())
        .is_some_and(|at| (0..RETRY).contains(&(now - at)))
}

pub(super) fn status(dir: &Path, holes: &[[i64; 2]], at: i64) -> Option<Value> {
    let end = holes.last()?[1];
    let folder = dir.join("history");
    let pending = next(holes, at);
    let state = if pending.is_none() {
        "complete"
    } else if retrying(&folder, chrono::Utc::now().timestamp()) {
        "retry"
    } else {
        "pending"
    };
    Some(json!({"state":state,"from":holes[0][0],"until":end,"through":at.min(end),"next":pending}))
}

// Save the last complete state before a jump. A future outage can resume
// here instead of downloading all intervening (already observed) days.
pub(super) fn anchor(dir: &Path, head: &Head) -> Result<()> {
    let folder = dir.join("history/anchor");
    fs::create_dir_all(&folder)?;
    let previous = Head::read(&folder, &head.key)?;
    let name = format!("{}.gz", head.digest);
    let dest = folder.join(&name);
    if !dest.try_exists()? {
        let src = dir.join(&name);
        if fs::hard_link(&src, &dest).is_err() {
            fs::copy(&src, &dest)?;
        }
    }
    let tmp = folder.join(format!(".{}.tmp", Uuid::new_v4()));
    write_json(&tmp, head)?;
    fs::rename(tmp, folder.join("latest.json"))?;
    if let Some(old) = previous
        && old.digest != head.digest
    {
        let _ = fs::remove_file(folder.join(format!("{}.gz", old.digest)));
    }
    Ok(())
}

fn resume(dir: &Path, key: &str, base: &Stamp, prev: Option<&Head>, from: i64) -> Result<State> {
    let folder = dir.join("history");
    let last = prev.map_or(base.source.until, |h| h.at);
    if from > last && from % BUCKET == 0 {
        let saved = folder.join("anchor");
        if let Ok(Some(h)) = Head::read(&saved, key)
            && h.at == from
            && let Ok(mut s) = State::load(&saved, base, Some(&h))
        {
            s.history = prev
                .and_then(|v| v.history.clone())
                .unwrap_or_else(|| super::directions::History::new(base.source.until));
            s.gaps.clear();
            return Ok(s);
        }
    }
    State::load(if prev.is_some() { &folder } else { dir }, base, prev)
}

struct Observations {
    seconds: u32,
    bars: Vec<Bar>,
    openings: Option<Vec<f64>>,
}

async fn candles(
    cache: &Cache,
    inst: &Instrument,
    requested: u32,
    start: i64,
    end: i64,
    now: i64,
) -> Result<Observations> {
    let gate = inst.exchange == "gate";
    let native = feed::native(&inst.exchange, requested);
    let seconds = if native || gate { requested } else { 60 };
    if matches!(seconds, 10 | 60 | 300)
        && let Ok(Some(bars)) = cache.native(inst, seconds, start, end).await
    {
        return Ok(Observations {
            seconds,
            bars,
            openings: None,
        });
    }
    if native || !gate {
        match feed::range(inst, seconds, start, end).await {
            Ok(bars) => {
                return Ok(Observations {
                    seconds,
                    bars,
                    openings: None,
                });
            }
            Err(e)
                if gate
                    && seconds < 300
                    && start < now - 9900 * i64::from(seconds)
                    && e.downcast_ref::<reqwest::Error>().and_then(|x| x.status())
                        == Some(reqwest::StatusCode::NOT_FOUND) => {}
            Err(e) => return Err(e),
        }
    }
    let (bars, first) = cache
        .chart_prints(inst, seconds, start, end)
        .await?
        .into_iter()
        .unzip();
    Ok(Observations {
        seconds,
        bars,
        openings: Some(first),
    })
}

async fn collect(
    cache: &Cache,
    src: &Source,
    state: &mut State,
    end: i64,
    now: i64,
) -> Result<(Batch, Replayed)> {
    let start = state.cursor.last;
    let idx = &src.bundle.index;
    let cfg = idx.refresh.as_ref().context("未启用增量行情")?;
    ensure!(
        end > start && end <= now && start % BUCKET == 0 && end % BUCKET == 0,
        "补算时段未完整收盘"
    );
    let inst = feed::contract(&idx.symbol, &idx.venue, cfg.trade_volume)?;
    let Observations {
        seconds,
        bars,
        openings,
    } = candles(cache, &inst, idx.interval, start, end, now).await?;
    let end = bars.last().context("缺少历史成交")?.ts;
    let clock = historical::mark_clock(&idx.venue, seconds, start, end, now);
    let (marks, funding, ()) = tokio::try_join!(
        historical::history_marks(&inst, seconds, start, end, clock),
        feed::rates(&inst, start, end),
        feed::Candles::Native.auxiliary(idx, &src.program, &mut state.market, start, end, false)
    )?;
    let run = Replayed {
        start,
        end,
        seconds,
        marks: clock.map_or(seconds, |m| m.widest()),
        prints: openings.is_some(),
    };
    Ok((
        Batch {
            start,
            bars,
            openings,
            marks,
            funding,
        },
        run,
    ))
}

async fn step(db: &Store, a: &Access, source: Source, now: i64) -> Result<bool> {
    let key = archive::key(&source.program, &source.bundle)?;
    let dir = source.cache.join(&key);
    let Some(head) = Head::read(&dir, &key)? else {
        return Ok(false);
    };
    let holes = head.missing(source.bundle.index.until)?;
    if holes.is_empty() {
        return Ok(false);
    }
    let folder = dir.join("history");
    if retrying(&folder, now) {
        return Ok(false);
    }
    fs::create_dir_all(&folder)?;
    let guard = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("repair.lock"))?;
    if fs2::FileExt::try_lock_exclusive(&guard).is_err() {
        return Ok(false);
    }
    let prev = Head::read(&folder, &key)?;
    let last = prev.as_ref().map_or(source.bundle.index.until, |h| h.at);
    let Some([from, target]) = next(&holes, last) else {
        return Ok(false);
    };
    let stale = folder.join("retry.json");
    let result = async {
        let (source, mut state, prev, key) = tokio::task::spawn_blocking(move || -> Result<_> {
            let base: Stamp = decode(&home::read(&dir.join("status.json"), 65536)?)?;
            ensure!(
                base.source.until == source.bundle.index.until
                    && base.source.start == source.bundle.index.start
                    && base.source.inputs
                        == source.program.profile.execution_modules.calibrated.inputs,
                "补算数据版本不匹配"
            );
            let s = resume(&dir, &key, &base, prev.as_ref(), from)?;
            Ok((source, s, prev, key))
        })
        .await??;
        let start = state.cursor.last;
        // An observed WS window can resume in the middle of a five-minute
        // bucket. Finish that closed bucket, clipping results to holes at read
        // time. Do not attach a coarse mark before its actual close.
        let end = ((start / DAY + 1) * DAY).min((target + BUCKET - 1) / BUCKET * BUCKET);
        if end > now {
            return Ok(false);
        }
        let cache = Cache::open(db, a).await?;
        let (batch, evidence) = collect(&cache, &source, &mut state, end, now).await?;
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let _guard = guard;
            source
                .bundle
                .models(&source.program, &mut state.market, start)?;
            state.advance(&source.program, batch, i64::from(evidence.seconds))?;
            ensure!(state.cursor.last == evidence.end, "历史补算未覆盖完整窗口");
            state.history.covered(evidence);
            persist(&folder, &key, &state, prev.as_ref())?;
            Ok(true)
        })
        .await?
    }
    .await;
    if result.is_err() {
        let scratch = stale.with_extension(format!("{}.tmp", Uuid::new_v4()));
        if write_json(&scratch, &now).is_ok() {
            let _ = fs::rename(scratch, stale);
        }
    } else {
        let _ = fs::remove_file(stale);
    }
    result
}

async fn cycle(db: &Store) -> Result<bool> {
    let names: Vec<String> = sqlx::query_scalar("SELECT workspace FROM accounts")
        .fetch_all(&db.auth)
        .await?;
    let mut progress = false;
    for workspace in names {
        let Ok(root) = home::root(db, &workspace) else {
            continue;
        };
        if !root.join("library.json").is_file() {
            continue;
        }
        let signals = crate::workbench::calibrated::root(db, &workspace);
        let a = Access {
            workspace,
            role: "editor".into(),
        };
        let Ok(catalog) = Catalog::load(db, &a, None).await else {
            continue;
        };
        let mut seen = HashSet::new();
        for profile in profiles(&catalog).filter(|p| p["projection"]["auto_update"] == true) {
            let Ok(source) = Source::local(&root, &signals, profile) else {
                continue;
            };
            if !source.program.auto_update
                || source.bundle.index.refresh.is_none()
                || !seen.insert(archive::key(&source.program, &source.bundle)?)
            {
                continue;
            }
            match step(db, &a, source, chrono::Utc::now().timestamp()).await {
                Ok(advanced) => progress |= advanced,
                Err(e) => eprintln!("历史多空补算暂缓 {e:#}"),
            }
        }
    }
    Ok(progress)
}
pub(super) async fn worker(db: &Store) {
    loop {
        let advanced = cycle(db).await.unwrap_or_else(|e| {
            eprintln!("历史补算暂缓 {e:#}");
            false
        });
        tokio::time::sleep(Duration::from_secs(if advanced { 3 } else { 60 })).await;
    }
}
