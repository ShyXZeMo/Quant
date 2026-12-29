//! A small append-only projection of *settled* candles and receipts.
//! The worker can run in a separate process. Its lease publishes a durable
//! byte boundary, never an unfinished line or the source archive.
use super::*;
use crate::{
    domain::Bar,
    engine::Fill,
    workbench::report::{self, FillGroups, MAX_DISPLAY_FILLS},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const MAX_BYTES: u64 = 48 * 1024 * 1024;
type Candle = [f64; 6];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::jobs) struct Head {
    id: String,
    start: i64,
    end: i64,
    step: i64,
    bytes: u64,
    bars: usize,
    fills: usize,
    truncated: bool,
    partial: Option<Candle>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    pub(super) id: String,
    pub(super) stream: String,
    #[serde(default)]
    pub(super) after: u64,
}

pub(super) struct Tape {
    pub(super) head: Head,
    out: BufWriter<File>,
    buffer: Vec<u8>,
    symbol: String,
    leverage: u16,
    pending: VecDeque<Fill>,
    groups: FillGroups,
    last: Option<Instant>,
}

impl Tape {
    pub(super) fn new(
        root: &Path,
        symbol: &str,
        leverage: u16,
        start: i64,
        until: i64,
        width: i64,
    ) -> Result<(Self, TempDir)> {
        ensure!(start >= 0 && start < until && width > 0, "回测图表区间错误");
        // Preserve the execution sampling clock. Only the display is grouped.
        let step = [10, 60, 300, 900, 1800, 3600, 14400, 86400]
            .into_iter()
            .find(|&s| s >= width && s % width == 0 && (until - start) / s <= 24000)
            .context("回测图表区间过长")?;
        std::fs::create_dir_all(root)?;
        let dir = tempfile::Builder::new()
            .prefix("replay-")
            .rand_bytes(16)
            .tempdir_in(root)?;
        let id = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let out = BufWriter::new(File::create_new(dir.path().join("events"))?);
        Ok((
            Self {
                head: Head {
                    id,
                    start,
                    end: start,
                    step,
                    bytes: 0,
                    bars: 0,
                    fills: 0,
                    truncated: false,
                    partial: None,
                },
                out,
                buffer: Vec::with_capacity(512),
                symbol: symbol.to_owned(),
                leverage,
                pending: VecDeque::new(),
                groups: FillGroups::default(),
                last: None,
            },
            dir,
        ))
    }
    fn append(&mut self, value: &impl Serialize) -> Result<()> {
        self.buffer.clear();
        serde_json::to_writer(&mut self.buffer, value)?;
        self.buffer.push(b'\n');
        self.head.bytes += self.buffer.len() as u64;
        ensure!(self.head.bytes <= MAX_BYTES, "临时回测图表过大");
        self.out.write_all(&self.buffer)?;
        Ok(())
    }
    fn candle(&mut self, b: Bar) -> Result<()> {
        let step = self.head.step;
        let t = (b.ts - 1) / step * step;
        let grid = self.head.start / step * step;
        ensure!(
            t == grid + self.head.bars as i64 * step,
            "实时图表出现未确认的行情缺口"
        );
        let row = self
            .head
            .partial
            .get_or_insert([t as f64, b.open, b.high, b.low, b.close, 0.]);
        row[2] = row[2].max(b.high);
        row[3] = row[3].min(b.low);
        row[4] = b.close;
        row[5] += b.volume;
        self.head.end = b.ts;
        if b.ts == t + step {
            let closed = self.head.partial.take().unwrap();
            self.append(&closed)?;
            self.head.bars += 1;
        }
        // Fills at the right edge belong to the next bar. Do not show them
        // until that bar is actually observed, including intrabar receipts.
        while self
            .pending
            .front()
            .is_some_and(|v| v.at < b.ts && v.visible_at <= b.ts)
        {
            let fill = self.pending.pop_front().unwrap();
            let row = self.groups.row(&self.symbol, self.leverage, &fill);
            self.append(&row)?;
            self.head.fills += 1;
        }
        Ok(())
    }
    pub(super) fn accept(
        &mut self,
        item: backtest::Observation<'_>,
        monitor: &Preparation,
    ) -> Result<()> {
        match item {
            backtest::Observation::Fill(f) if f.at >= self.head.start => {
                if self.head.fills + self.pending.len() < MAX_DISPLAY_FILLS {
                    self.pending.push_back(f.clone());
                } else {
                    self.head.truncated = true;
                }
            }
            backtest::Observation::Close(bar) if bar.ts > self.head.end => {
                self.candle(bar)?;
                if self
                    .last
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
                {
                    self.publish(monitor)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn publish(&mut self, monitor: &Preparation) -> Result<()> {
        self.out.flush()?;
        monitor.change(|d| d.replay = Some(self.head.clone()));
        self.last = Some(Instant::now());
        Ok(())
    }
}

pub(in crate::jobs) async fn observe(
    db: &Store,
    lease: &Lease,
    job: &Job,
    monitor: Preparation,
) -> Result<(backtest::Observe, Option<TempDir>)> {
    let Some(raw): Option<String> = sqlx::query_scalar(
        "SELECT metadata FROM desk_runs WHERE workspace=? AND job_id=? AND hidden=0",
    )
    .bind(&lease.workspace)
    .bind(&lease.id)
    .fetch_optional(&db.app)
    .await?
    else {
        return Ok((None, None));
    };
    let run = report::decode(&raw)?;
    let width = i64::from(job.data.interval_secs);
    let (mut tape, dir) = Tape::new(
        &db.workspace(&lease.workspace).join("cache"),
        &job.instrument.symbol,
        job.strategy.leverage,
        run.from,
        run.until,
        width,
    )?;
    let mut active = true;
    let observer = move |item: backtest::Observation<'_>| {
        if active && let Err(e) = tape.accept(item, &monitor) {
            active = false;
            monitor.change(|d| d.replay = None);
            eprintln!("实时回测图表更新中断 {e}");
        }
    };
    Ok((Some(Box::new(observer)), Some(dir)))
}

async fn current(db: &Store, access: &Access, id: &str) -> Result<Option<Head>> {
    let view:Option<sqlx::types::Json<Display>>=sqlx::query_scalar(
        "SELECT p.payload FROM desk_replay_progress p
         JOIN jobs j ON j.id=p.job_id AND j.attempt=p.attempt
         JOIN desk_runs d ON d.workspace=j.workspace AND d.job_id=j.id
         WHERE j.workspace=? AND j.id=? AND d.hidden=0 AND j.status='running' AND j.lease_until>unixepoch()")
        .bind(&access.workspace).bind(id).fetch_optional(&db.app).await?;
    Ok(view.and_then(|d| d.0.replay))
}

pub(crate) async fn read(db: &Store, access: &Access, q: Query) -> Result<Value> {
    let Some(head) = current(db, access, &q.id)
        .await?
        .filter(|h| h.id == q.stream)
    else {
        return Ok(Value::Null);
    };
    ensure!(
        head.id
            .strip_prefix("replay-")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            && q.after <= head.bytes
            && head.bytes <= MAX_BYTES,
        "回测图表游标无效"
    );
    let file = db
        .workspace(&access.workspace)
        .join("cache")
        .join(&head.id)
        .join("events");
    let reply = tokio::task::spawn_blocking(move || -> Result<Value> {
        let mut reader = match File::open(file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
            Err(e) => return Err(e.into()),
        };
        if q.after > 0 {
            reader.seek(SeekFrom::Start(q.after - 1))?;
            let mut prev = [0];
            reader.read_exact(&mut prev)?;
            ensure!(prev[0] == b'\n', "回测图表游标未对齐");
        }
        let mut bytes = vec![0; (head.bytes - q.after) as usize];
        reader.read_exact(&mut bytes)?;
        let mut events = Vec::new();
        for row in bytes.split(|&c| c == b'\n').filter(|v| !v.is_empty()) {
            events.push(serde_json::from_slice::<Value>(row)?);
        }
        let mut result = json!({"head":head,"after":q.after});
        result["events"] = Value::Array(events);
        Ok(result)
    })
    .await??;
    // A close, cancellation or takeover while reading must invalidate
    // the response even when a stale browser still knows its old cursor.
    Ok(
        if current(db, access, &q.id)
            .await?
            .is_some_and(|h| h.id == q.stream)
        {
            reply
        } else {
            Value::Null
        },
    )
}
