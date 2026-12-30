//! Background calibration is opt-in per profile and per local source. It
//! consumes only closed public observations, never touches trading accounts,
//! and keeps a separate cursor from verified historical reports.
use super::{
    Compiled,
    archive::{self, Stamp},
    compile,
    dataset::{self, Bundle, Market},
    feed::{self, Batch},
    home,
};
use crate::{
    domain::decode,
    jobs::Preparation,
    learning::{
        release::Projection,
        runner::{Cursor, Progress, Sink},
        screen::Impulse,
    },
    storage::{Store, write_json},
    workbench::catalog::Catalog,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub(crate) mod directions;
pub(crate) mod online;
mod repair;
mod viewport;
const BUCKET: i64 = 300;
const STATE_LIMIT: u64 = 256 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct State {
    cursor: Cursor,
    market: Market,
    // Kept with the small public-facing checkpoint header, not the
    // learner. Reading a chart never deserializes a training state.
    #[serde(skip)]
    history: directions::History,
    recent: Signals,
    gaps: Vec<[i64; 2]>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Signals {
    at: Option<i64>,
    side: Option<i8>,
}
impl Sink for Signals {
    fn decision(&mut self, _: Projection) -> Result<()> {
        Ok(())
    }
    fn signal(&mut self, s: &Impulse) {
        self.at = Some(s.at);
        self.side = Some(s.side);
    }
}
#[derive(Serialize, Deserialize)]
struct Head {
    key: String,
    digest: String,
    at: i64,
    gaps: Vec<[i64; 2]>,
    progress: Progress,
    #[serde(default)]
    history: Option<directions::History>,
    recent: Signals,
}
impl Head {
    fn read(dir: &Path, key: &str) -> Result<Option<Self>> {
        let path = dir.join("latest.json");
        if !path.try_exists()? {
            return Ok(None);
        }
        let head: Self = decode(&home::read(&path, directions::HEAD_LIMIT)?)?;
        ensure!(
            head.key == key
                && head.digest.len() == 64
                && head.digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "增量版本不匹配"
        );
        Ok(Some(head))
    }
    fn view(&self, base: &Stamp) -> Value {
        json!({"as_of":self.at,"gaps":self.gaps,"recent":self.recent,"progress":self.progress,
        "appended":self.progress.samples.saturating_sub(base.progress.samples),"archive_until":base.source.until})
    }
}
fn persist(dir: &Path, key: &str, state: &State, old: Option<&Head>) -> Result<Head> {
    let mut stream = GzEncoder::new(Vec::new(), Compression::fast());
    let body = serde_json::to_vec(state)?;
    ensure!(body.len() as u64 <= STATE_LIMIT, "增量校准状态超出限制");
    stream.write_all(&body)?;
    let bytes = stream.finish()?;
    let digest = dataset::hash(&bytes);
    let head = Head {
        key: key.into(),
        digest,
        at: state.cursor.last,
        gaps: state.gaps.clone(),
        progress: state.cursor.progress.clone(),
        history: Some(state.history.clone()),
        recent: state.recent.clone(),
    };
    let blob = dir.join(format!("{}.gz", head.digest));
    let scratch = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut f = fs::File::create_new(&scratch)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&scratch, &blob)?;
        write_json(&scratch, &head)?;
        fs::rename(&scratch, dir.join("latest.json"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&scratch);
    }
    result?;
    if let Some(previous) = old
        && previous.digest != head.digest
    {
        let _ = fs::remove_file(dir.join(format!("{}.gz", previous.digest)));
    }
    Ok(head)
}
impl State {
    fn restore(dir: &Path, prev: &Head, start: i64) -> Result<Self> {
        let bytes = home::read(&dir.join(format!("{}.gz", prev.digest)), STATE_LIMIT)?;
        ensure!(dataset::hash(&bytes) == prev.digest, "最新校准断点校验失败");
        let mut json = Vec::new();
        GzDecoder::new(&bytes[..])
            .take(STATE_LIMIT + 1)
            .read_to_end(&mut json)?;
        ensure!(json.len() as u64 <= STATE_LIMIT, "增量断点超出限制");
        let mut state: State = decode(&json)?;
        // Older versions retained only the most recent raw pulse.
        // Never claim that missing history as verified coverage.
        state.history = prev
            .history
            .clone()
            .unwrap_or_else(|| directions::History::new(prev.at));
        ensure!(
            state.cursor.last == prev.at && prev.at >= start,
            "增量校准边界无效"
        );
        Ok(state)
    }
    fn load(dir: &Path, base: &Stamp, previous: Option<&Head>) -> Result<Self> {
        if let Some(prev) = previous {
            return Self::restore(dir, prev, base.source.until);
        }
        let buf = home::read(&dir.join("state.json"), STATE_LIMIT)?;
        ensure!(dataset::hash(&buf) == base.state, "校准断点指纹不一致");
        let cursor: Cursor = decode(&buf)?;
        ensure!(cursor.last == base.source.until, "校准边界不一致");
        Ok(Self {
            cursor,
            market: Market::default(),
            history: directions::History::new(base.source.until),
            recent: Signals::default(),
            gaps: Vec::new(),
        })
    }

    fn append(&mut self, c: &Compiled, batch: Batch) -> Result<()> {
        self.append_with(c, batch, None)
    }
    fn append_with(
        &mut self,
        c: &Compiled,
        batch: Batch,
        financing: Option<&mut online::financing::Financing>,
    ) -> Result<()> {
        let width = i64::from(c.profile.execution_modules.context.interval);
        ensure!(
            batch.marks.len() == batch.bars.len() + 1
                && batch
                    .marks
                    .iter()
                    .enumerate()
                    .all(|(i, b)| b.ts == batch.start + i as i64 * width),
            "实时标记价未连续覆盖"
        );
        self.advance(c, batch, width, None, financing)
    }

    fn replay(&mut self, c: &Compiled, batch: Batch, runs: &[directions::Replayed]) -> Result<()> {
        let first = runs.first().context("缺少预览起点")?;
        let last = runs.last().context("缺少预览终点")?;
        ensure!(
            first.start == batch.start
                && Some(last.end) == batch.bars.last().map(|b| b.ts)
                && first.marks > 0
                && last.marks > 0
                && runs.iter().all(|r| r.seconds == first.seconds),
            "预览精度与收盘区间不符"
        );
        self.advance(
            c,
            batch,
            i64::from(first.seconds),
            Some((first.marks, last.marks)),
            None,
        )
    }

    // Historical observers can consume a coarser, explicitly disclosed
    // mark feed. The live entry point above always requires every sample.
    fn advance(
        &mut self,
        c: &Compiled,
        batch: Batch,
        width: i64,
        history: Option<(u32, u32)>,
        mut financing: Option<&mut online::financing::Financing>,
    ) -> Result<()> {
        let m = &c.profile.execution_modules.context;
        let p = c.recipe.compile(&c.plan, m.lot_size, m.tick_size, width)?;
        let source = self.market.sources();
        let cursor = &mut self.cursor;
        let clock = history.unwrap_or((1, 1));
        let mut rates = super::historical::funding::amounts(
            &batch.marks,
            batch.funding,
            history.is_some() && m.venue == "gate",
        )?
        .into_iter()
        .peekable();
        let end = batch.bars.last().context("没有已收盘的采样")?.ts;
        let (first_mark, last_mark) = repair::mark_bounds(batch.start, end, clock.0, clock.1);
        ensure!(
            batch.start >= cursor.last
                && batch.marks.first().is_some_and(|b| b.ts == first_mark)
                && batch.marks.last().is_some_and(|b| b.ts == last_mark)
                && batch.marks.windows(2).all(|w| w[0].ts < w[1].ts),
            "更新区间不连续"
        );
        if batch.start > cursor.last {
            self.gaps.push([cursor.last, batch.start]);
            if self.gaps.len() > 128 {
                let [_, end] = self.gaps.remove(0);
                self.history.trim(end);
            }
            self.recent = Signals::default();
            cursor.resume_after_gap(&p)?;
            cursor.prime(&p, source.candles, batch.start, &mut self.recent)?;
        }
        let mut journal = directions::Observer {
            history: &mut self.history,
            recent: &mut self.recent,
        };
        let mut five = source
            .candles
            .partition_point(|v| v[0] <= batch.start as f64);
        cursor.mark = batch.marks[0].close;
        ensure!(
            batch
                .openings
                .as_ref()
                .is_none_or(|v| v.len() == batch.bars.len()),
            "缺少窗口首笔时间"
        );
        let mut marks = batch.marks[1..].iter().peekable();
        for (i, mut bar) in batch.bars.into_iter().enumerate() {
            let t = bar.ts;
            ensure!(t == cursor.last + p.step, "行情未连续覆盖");
            let first = batch
                .openings
                .as_ref()
                .map_or((t - p.step) as f64, |v| v[i]);
            ensure!(
                first >= (t - p.step) as f64
                    && (first < t as f64
                        || (first == t as f64 && bar.volume == 0. && bar.high == bar.low)),
                "逐笔首价时间越界"
            );
            let row = [
                t as f64, bar.close, first, bar.open, bar.high, bar.low, bar.volume,
            ];
            cursor.opening(&p, &source, row, &mut journal)?;
            while let Some((at, amount)) = rates.next_if(|(at, _)| *at <= t) {
                ensure!(at > batch.start, "资金费不属于本次更新");
                cursor.fund(&p, at as f64, cursor.funding + amount);
            }
            while let Some(mark) = marks.next_if(|b| b.ts <= t) {
                if let Some(f) = financing.as_deref_mut() {
                    f.observe(cursor, &p, mark.ts, mark.close);
                }
                cursor.mark(&p, mark.ts as f64, mark.close, &mut journal)?;
            }
            let candle = if t % 300 == 0 {
                let k = source
                    .candles
                    .get(five)
                    .copied()
                    .context("主周期行情未就绪")?;
                five += 1;
                Some(k)
            } else {
                None
            };
            bar.mark = Some(cursor.mark);
            cursor.sample(&p, &source, bar, first, candle, &mut journal)?;
        }
        ensure!(
            rates.next().is_none() && marks.next().is_none(),
            "剩余标记价或费率超出时段"
        );
        cursor.refresh(&p, &source, cursor.last)?;
        feed::retain(&mut self.market, cursor.last);
        Ok(())
    }
}

struct Source {
    bundle: Bundle,
    program: Compiled,
    cache: PathBuf,
    signals: PathBuf,
}
impl Source {
    fn local(root: &Path, signals: &Path, profile: &Value) -> Result<Self> {
        let program = compile(profile)?;
        let bundle = Bundle::workspace(root, &program)?;
        Ok(Self {
            bundle,
            program,
            cache: root.join("cache"),
            signals: signals.to_owned(),
        })
    }
    fn overview(&self) -> Result<Value> {
        let key = archive::key(&self.program, &self.bundle)?;
        let dir = self.cache.join(&key);
        let base: Stamp = decode(&home::read(&dir.join("status.json"), 65536)?)?;
        let mut result = if let Some(head) = Head::read(&dir, &key)? {
            let mut view = head.view(&base);
            let holes = head.missing(base.source.until)?;
            if !holes.is_empty() {
                let at = Head::read(&dir.join("history"), &key)
                    .ok()
                    .flatten()
                    .map_or(base.source.until, |v| v.at);
                view["history_repair"] = json!(repair::status(&dir, &holes, at));
            }
            view
        } else {
            json!({"as_of":base.source.until,"archive_until":base.source.until,"progress":base.progress,"appended":0,"gaps":[]})
        };
        if let Ok(buf) = home::read(&dir.join("retry.json"), 4096)
            && let Ok(v) = decode::<Value>(&buf)
            && v["at"]
                .as_i64()
                .is_some_and(|t| t > result["as_of"].as_i64().unwrap_or_default())
        {
            result["retry"] = v;
        }
        Ok(result)
    }
    async fn run(
        mut self,
        now: i64,
        until: i64,
        observed: Option<feed::observed::Tape>,
    ) -> Result<Value> {
        ensure!(self.bundle.index.refresh.is_some(), "数据源没有增量配置");
        let key = archive::key(&self.program, &self.bundle)?;
        let dir = self.cache.join(&key);
        let (this, base) = tokio::task::spawn_blocking(move || -> Result<_> {
            let base = archive::build(
                &self.bundle,
                &mut self.program,
                &self.cache,
                &self.signals,
                &Preparation::default(),
            )?;
            Ok((self, base))
        })
        .await??;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("update.lock"))?;
        if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
            return this.overview();
        }
        let head = Head::read(&dir, &key)?;
        let last = head.as_ref().map_or(base.source.until, |h| h.at);
        if until <= last {
            return this.overview();
        }
        let state_dir = dir.clone();
        let (this, mut state, head, base) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut state = State::load(&state_dir, &base, head.as_ref())?;
            // If the previous segment expired, gather() resets the lookback
            // buffers, so attach model coefficients only after that step.
            feed::retain(&mut state.market, last);
            Ok((this, state, head, base))
        })
        .await??;
        let index = &this.bundle.index;
        let got = if let Some(tape) = observed {
            tape.gather(index, &this.program, &mut state.market, last, until)
                .await
        } else {
            feed::gather(index, &this.program, &mut state.market, last, until).await
        };
        let batch = match got {
            Ok(b) => b,
            Err(err) => {
                let scratch = dir.join(format!(".{}.tmp", Uuid::new_v4()));
                let status = json!({"at":now,"message":"行情未完整收盘或暂时不可用，后台将重试"});
                if write_json(&scratch, &status).is_ok() {
                    let _ = fs::rename(scratch, dir.join("retry.json"));
                }
                return Err(err);
            }
        };
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let _lock = lock;
            this.bundle
                .models(&this.program, &mut state.market, batch.start)?;
            if batch.start > state.cursor.last
                && let Some(anchor) = head.as_ref()
                && let Err(e) = repair::anchor(&dir, anchor)
            {
                eprintln!("保存历史补算断点失败 {e:#}");
            }
            state.append(&this.program, batch)?;
            ensure!(state.cursor.last == until, "未覆盖目标校准日");
            let result = persist(&dir, &key, &state, head.as_ref())?.view(&base);
            let _ = fs::remove_file(dir.join("retry.json"));
            Ok(result)
        })
        .await?
    }
}
/// Explicit CLI synchronization uses the same sidecar files as offline replay.
pub async fn synchronize(profile: &Value, input: &Path) -> Result<Value> {
    let program = compile(profile)?;
    let bundle = Bundle::open(input, &program)?;
    let cache = input.join("cache");
    let (observed, until) = if feed::observed::required(&bundle.index) {
        let (tape, t) = feed::observed::Tape::once(&bundle.index).await?;
        (Some(tape), t)
    } else {
        (
            None,
            (chrono::Utc::now().timestamp() - 15).div_euclid(BUCKET) * BUCKET,
        )
    };
    Source {
        program,
        bundle,
        cache: cache.join("state"),
        signals: cache.join("signals"),
    }
    .run(chrono::Utc::now().timestamp(), until, observed)
    .await
}

fn profiles(c: &Catalog) -> impl Iterator<Item = &Value> {
    c.factor_profiles
        .iter()
        .chain(&c.profiles)
        .chain(&c.managed_profiles)
        .filter(|v| super::selected(v))
}

pub(crate) fn status(db: &Store, ws: &str, c: &Catalog) -> Value {
    let Ok(dir) = home::root(db, ws) else {
        return json!({});
    };
    let mut out = json!({});
    for p in profiles(c) {
        let Some(id) = p["id"].as_str() else {
            continue;
        };
        let source = Source::local(&dir, &super::super::calibrated::root(db, ws), p);
        let (mut view, capability) = match source {
            Err(_) => {
                let key = p["projection"]["dataset"].as_str().unwrap_or_default();
                let message = if !home::open(&dir)
                    .is_ok_and(|index| index.datasets.iter().any(|id| id == key))
                {
                    "本工作区没有原数据源。可在数据输入中选择或生成独立版本。"
                } else if Bundle::market(&dir.join("datasets").join(key)).is_err() {
                    "原数据源的行情清单缺失或无效。可生成新版本后自行切换。"
                } else {
                    "请核对所选版本的平台、合约、参照合约、采样周期和价格模型。"
                };
                (
                    json!({"message":message,"source_issue":message}),
                    Err(anyhow::anyhow!(message)),
                )
            }
            Ok(source) if !source.bundle.complete() => {
                let message = "原数据源的行情或价格模型文件不完整。可生成新版本后自行切换。";
                (
                    json!({"message":message,"source_issue":message}),
                    Err(anyhow::anyhow!(message)),
                )
            }
            Ok(source) => {
                let capability = online::capable(&source.bundle, &source.program);
                let view = source.overview().unwrap_or_else(|_| {
                    if capability.is_err() {
                        json!({"message":"首次回测时生成样本与校准记录。"})
                    } else if source.program.auto_update {
                        json!({"message":"正在等待首轮后台校准完成。"})
                    } else {
                        json!({"message":"首次回测或运行时建立校准断点。"})
                    }
                });
                (view, capability)
            }
        };
        view["realtime"] = json!(capability.is_ok());
        if let Err(reason) = capability {
            view["realtime_block"] = json!(reason.to_string());
        }
        out[id] = view;
    }
    out
}

async fn cycle(db: &Store, feeds: &mut feed::observed::Recorders) -> Result<()> {
    let names: Vec<String> = sqlx::query_scalar("SELECT workspace FROM accounts")
        .fetch_all(&db.auth)
        .await?;
    for workspace in names {
        let Ok(dir) = home::root(db, &workspace) else {
            continue;
        };
        if home::open(&dir).is_err() {
            continue;
        }
        let signals = super::super::calibrated::root(db, &workspace);
        let a = Access {
            workspace,
            role: "editor".into(),
        };
        let Ok(c) = Catalog::load(db, &a, None).await else {
            continue;
        };
        let mut checked = std::collections::HashSet::new();
        for p in profiles(&c).filter(|p| p["projection"]["auto_update"] == true) {
            let Ok(src) = Source::local(&dir, &signals, p) else {
                continue;
            };
            if !src.program.auto_update
                || src.bundle.index.refresh.is_none()
                || !checked.insert(archive::key(&src.program, &src.bundle)?)
            {
                continue;
            }
            let observed = feeds.get(&src.bundle.index);
            let now = chrono::Utc::now().timestamp();
            let until = (now - 15).div_euclid(BUCKET) * BUCKET;
            if observed.as_ref().is_some_and(|tape| !tape.covers(until)) {
                continue;
            }
            if let Ok(v) = src.overview()
                && (v["as_of"].as_i64().is_some_and(|t| t >= until)
                    || v["retry"]["at"].as_i64().is_some_and(|t| now - t < 120))
            {
                continue;
            }
            if let Err(e) = src.run(now, until, observed).await {
                eprintln!("校准更新暂缓 {e:#}");
            }
        }
    }
    Ok(())
}

pub(crate) async fn worker(db: Store) {
    tokio::join!(
        refresh_worker(&db),
        repair::worker(&db),
        viewport::worker(&db),
        super::provision::worker(&db)
    );
}

async fn refresh_worker(db: &Store) {
    let mut feeds = feed::observed::Recorders::default();
    loop {
        if let Err(e) = cycle(db, &mut feeds).await {
            eprintln!("校准服务暂缓 {e:#}");
        } else {
            feeds.sweep();
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
