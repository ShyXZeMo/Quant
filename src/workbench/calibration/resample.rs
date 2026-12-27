//! Derived candles are content-addressed and private. Never interpolate a
//! transaction or a high/low path. A coarse window with no tape remains one
//! coarse observation, even if adjacent windows can be resolved to seconds.
use super::{
    Compiled, Research, archive,
    dataset::{self, Bundle},
};
use crate::{
    backtest::calibrated::Series,
    domain::fingerprint,
    jobs::Preparation,
    market::policy::{Evaluation, Matching, Playback},
    storage::Staging,
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

pub(super) fn coverage(data: &Bundle) -> Result<Vec<u8>> {
    let i = &data.index;
    let mask = data.file("coverage.bin", 256 * 1024 * 1024)?;
    ensure!(
        mask.len() as i64 == (i.until - i.start) / i64::from(i.interval)
            && mask.iter().all(|x| *x <= 1),
        "逐笔覆盖标记无效"
    );
    Ok(mask)
}

pub(super) fn describe(
    data: &Bundle,
    program: Option<&Compiled>,
    run: &mut Research,
) -> Result<()> {
    let i = &data.index;
    let step = run.sample_seconds;
    let native = i.interval;
    let width = i64::from(step.max(native));
    ensure!(
        step > 0
            && native > 0
            && run.from >= i.start
            && run.until <= i.until
            && run.until > run.from
            && step.max(native).is_multiple_of(step.min(native))
            && run.from % width == 0
            && run.until % width == 0,
        "历史区间需与 {} 秒窗口对齐",
        width
    );
    ensure!(
        i.start % width == 0 && i.until % width == 0,
        "归档首尾没有完整的 {} 秒窗口",
        width
    );
    let runtime = run
        .runtime
        .unwrap_or_default()
        .resolve(Evaluation::Close, Matching::Trades);
    if let Some(c) = program {
        ensure!(
            step < 300 || c.recipe.sample_closes || runtime.evaluation.intrabar(),
            "此方案只使用盘中信号，5 分钟采样请开启盘中评估"
        );
        let m = &c.profile.execution_modules.context;
        c.recipe
            .compile(&c.plan, m.lot_size, m.tick_size, i64::from(step))?;
    }
    let flags = coverage(data)?;
    let bucket = |t| ((t - i.start) / i64::from(native)) as usize;
    let rows = flags
        .get(bucket(run.from)..bucket(run.until))
        .context("逐笔覆盖信息未包含请求的区间")?;
    let total_windows = ((run.until - run.from) / width) as u64;
    let covered_windows = rows
        .chunks_exact(width as usize / native as usize)
        .filter(|r| !r.contains(&0))
        .count() as u64;
    run.playback = Some(Playback {
        runtime,
        marks: None,
        historical_fit_until: None,
        requested_seconds: step,
        effective_seconds: step,
        coverage_seconds: width as u32,
        total_windows,
        covered_windows,
        estimated: covered_windows < total_windows || runtime.matching == Matching::Bars,
    });
    Ok(())
}

pub(super) fn prints(data: &Bundle, tick: &mut impl FnMut() -> Result<()>) -> Result<Series<3>> {
    let i = &data.index;
    Series::open(
        &data.path.join("trades.bin"),
        &i.files["trades.bin"],
        |[t, p, v]| {
            (i.start as f64 * 1e6..i.until as f64 * 1e6).contains(&t)
                && t.fract() == 0.
                && (1e-12..=1e12).contains(&p)
                && (1e-12..=1e12).contains(&v)
        },
        tick,
    )
}

struct Candles {
    file: BufWriter<fs::File>,
    hash: Sha256,
    pending: Option<[f64; 7]>,
}
impl Candles {
    fn new(path: &Path) -> Result<Self> {
        Ok(Self {
            file: BufWriter::with_capacity(256 * 1024, fs::File::create_new(path)?),
            hash: Sha256::new(),
            pending: None,
        })
    }
    fn flush(&mut self) -> Result<()> {
        if let Some(row) = self.pending.take() {
            let raw = row.map(f64::to_le_bytes);
            self.hash.update(raw.as_flattened());
            self.file.write_all(raw.as_flattened())?;
        }
        Ok(())
    }
    fn push(&mut self, row: [f64; 7]) -> Result<()> {
        if let Some(p) = &mut self.pending {
            if p[0] == row[0] {
                p[1] = row[1];
                p[4] = p[4].max(row[4]);
                p[5] = p[5].min(row[5]);
                p[6] += row[6];
                return Ok(());
            }
            ensure!(p[0] < row[0], "重采样行情时间倒退");
            self.flush()?;
        }
        self.pending = Some(row);
        Ok(())
    }
    fn finish(mut self) -> Result<String> {
        self.flush()?;
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(hex::encode(self.hash.finalize()))
    }
}

fn materialize(data: &Bundle, step: u32, path: &Path, progress: &Preparation) -> Result<()> {
    let mut index = data.index.clone();
    let old = i64::from(index.interval);
    let new = i64::from(step);
    let mask = coverage(data)?;
    let mut coverage = if new < old {
        let scale = (old / new) as usize;
        ensure!(
            mask.len() * scale <= 256 * 1024 * 1024,
            "细分采样覆盖标记过大"
        );
        mask.iter()
            .flat_map(|x| std::iter::repeat_n(*x, scale))
            .collect::<Vec<_>>()
    } else {
        mask.chunks_exact((new / old) as usize)
            .map(|part| u8::from(!part.contains(&0)))
            .collect()
    };
    let mut bars = Series::open(
        &data.path.join("bars.bin"),
        &index.files["bars.bin"],
        |row: [f64; 7]| {
            let [t, c, first, o, h, l, v] = row;
            t > 0.
                && t % old as f64 == 0.
                && first >= t - old as f64
                && first < t
                && l > 0.
                && h <= 1e12
                && l <= c.min(o)
                && h >= c.max(o)
                && (0.0..=1e21).contains(&v)
        },
        &mut || {
            progress.add(0, 0);
            Ok(())
        },
    )?;
    let mut trades = if new < old {
        Some(prints(data, &mut || {
            progress.add(0, 0);
            Ok(())
        })?)
    } else {
        None
    };
    let mut out = Candles::new(&path.join("bars.bin"))?;
    let mut pos = 0;
    let mut prior = 0;
    for j in 0..bars.len {
        let mut row = bars.row(j)?;
        let end = row[0] as i64;
        ensure!(end > prior, "历史采样重复");
        prior = end;
        if end > index.until {
            break;
        }
        if end <= index.start && new < old {
            // Keep actual pre-start closes for the pullback lookback.
            if end < index.start - 86400 - new {
                continue;
            }
            out.push(row)?;
            continue;
        }
        if let Some(tape) = &mut trades {
            let k = ((end - old - index.start) / old) as usize;
            if mask[k] == 1 {
                let lo = (end - old) as f64 * 1e6;
                let hi = end as f64 * 1e6;
                if pos < tape.len && tape.row(pos)?[0] < lo {
                    pos = tape.lower(lo)?;
                }
                let begin = pos;
                let last = tape.lower(hi)?;
                if last > begin {
                    while pos < last {
                        let [t, price, volume] = tape.row(pos)?;
                        let close = (t as i64 / (new * 1_000_000) + 1) * new;
                        out.push([close as f64, price, t / 1e6, price, price, price, volume])?;
                        pos += 1;
                    }
                    continue;
                }
                let left = k * (old / new) as usize;
                coverage[left..left + (old / new) as usize].fill(0);
            }
            // Unknown order inside this original bar. Its opening and final
            // close stay visible only at their respective recorded times.
            out.push(row)?;
        } else {
            row[0] = ((end + new - 1) / new * new) as f64;
            out.push(row)?;
        }
    }
    index.files.insert("bars.bin".into(), out.finish()?);
    index
        .files
        .insert("coverage.bin".into(), dataset::hash(&coverage));
    fs::write(path.join("coverage.bin"), coverage)?;
    index.fallback_interval = (new < old).then_some(index.interval);
    index.interval = step;
    for name in index
        .files
        .keys()
        .filter(|n| !matches!(n.as_str(), "coverage.bin" | "bars.bin"))
    {
        let dest = path.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        archive::link(&data.path.join(name), &dest)?;
    }
    fs::write(path.join("market.json"), serde_json::to_vec(&index)?)?;
    Ok(())
}

pub(super) fn prepare(
    data: Bundle,
    c: &mut Compiled,
    root: &Path,
    step: u32,
    evaluation: Evaluation,
    p: &Preparation,
) -> Result<Bundle> {
    let mut data = retime(data, root, step, p)?;
    c.profile.execution_modules.context.interval = step;
    data.validate(c)?;
    if evaluation.intrabar() {
        data.hash = fingerprint(&("ordered-clock-v1", &data.hash, evaluation))?;
        data.evaluation = evaluation;
    }
    Ok(data)
}

pub(super) fn retime(mut data: Bundle, root: &Path, step: u32, p: &Preparation) -> Result<Bundle> {
    if step != data.index.interval {
        let folder = root.join("cache").join("sampling").join(fingerprint(&(
            "sampling-v2",
            &data.hash,
            step,
        ))?);
        if !folder.try_exists()? {
            fs::create_dir_all(folder.parent().unwrap())?;
            let stage = Staging::new(&folder)?;
            materialize(&data, step, stage.path(), p)?;
            if let Err(e) = stage.publish(&folder)
                && !folder.try_exists()?
            {
                return Err(e);
            }
        }
        data = Bundle::market(&folder)?;
        ensure!(data.index.interval == step, "衍生行情周期错位");
    }
    Ok(data)
}
