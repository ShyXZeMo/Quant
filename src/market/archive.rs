//! Immutable tape identity includes contract units, sampling interval and every value.
//! Parquet encoding / row-group boundaries do not affect that identity.
use super::validate_next;
use crate::{
    domain::{Bar, Instrument, fingerprint},
    storage::{Staging, columnar::Table, hash_file, read_json, write_json},
};
use anyhow::{Context, Result, ensure};
use parquet::{
    file::reader::{FileReader, SerializedFileReader},
    record::{Field, Row},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregation {
    Trades,
    ActiveSeconds,
}

/// UTC candle opens in [from, to). Quantity is always in base currency.
/// Kept alongside the immutable input so a replay never needs the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    /// Requested market. Absent in older reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spot: bool,
    /// Absent for native-resolution candles and older reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregation: Option<Aggregation>,
    pub exchange: String,
    pub symbol: String,
    pub from: i64,
    pub to: i64,
    pub step: u32,
    pub rows: u64,
}
impl Replacement {
    pub(crate) fn legacy_aggregation(&self) -> bool {
        !self.spot
            && self.step == 10
            && match self.exchange.as_str() {
                "binance" => self.aggregation != Some(Aggregation::Trades),
                "okx" => self.aggregation != Some(Aggregation::ActiveSeconds),
                _ => false,
            }
    }

    pub(crate) fn clipped(&self, start: i64, end: i64) -> Option<Self> {
        let from = self.from.max(start);
        let to = self.to.min(end);
        (from < to && self.step > 0).then(|| Self {
            from,
            to,
            rows: ((to - from) / i64::from(self.step)) as u64,
            ..self.clone()
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Archive {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replacements: Vec<Replacement>,
    pub id: String,
    pub instrument: Instrument,
    pub interval_secs: u32,
    pub rows: u64,
    pub from: i64,
    pub to: i64,
    pub sha256: String,
}

#[derive(Clone, Default)]
pub struct TapeHash(Sha256);
impl TapeHash {
    pub fn push(&mut self, bar: Bar) {
        self.0.update(bar.ts.to_le_bytes());
        self.0.update(bar.visible().to_le_bytes());
        for x in [
            bar.open,
            bar.high,
            bar.low,
            bar.close,
            bar.volume,
            bar.mark(),
            bar.funding_bps.unwrap_or(0.),
        ] {
            self.0.update(x.to_le_bytes());
        }
        self.0
            .update(bar.liquidity_lots.unwrap_or(-1).to_le_bytes());
        self.0.update([
            bar.mark.is_some() as u8,
            bar.funding_bps.is_some() as u8,
            bar.visible_at.is_some() as u8,
        ]);
    }
    pub fn hex(&self) -> String {
        hex::encode(self.0.clone().finalize())
    }
    pub fn id(&self, inst: &Instrument, interval: u32) -> Result<String> {
        fingerprint(&(inst, interval, self.hex()))
    }
}

pub fn create(
    root: &Path,
    inst: &Instrument,
    interval: u32,
    bars: impl IntoIterator<Item = Result<Bar>>,
) -> Result<Archive> {
    let mut writer = Writer::new(root, inst, interval)?;
    writer.extend(bars)?;
    writer.finish()
}

/// One Parquet stream across all input windows. A gap, error or cancelled
/// request drops the staging directory without publishing a partial tape.
pub(crate) struct Writer {
    // Close the file before dropping its staging directory on Windows.
    table: Table<Bar>,
    stage: Staging,
    inst: Instrument,
    interval: u32,
    tape: TapeHash,
    prior: Option<Bar>,
    from: i64,
    rows: u64,
}

impl Writer {
    pub fn new(root: &Path, inst: &Instrument, interval: u32) -> Result<Self> {
        inst.validate()?;
        let stage = Staging::new(&root.join(format!(".input-{}", uuid::Uuid::new_v4())))?;
        Ok(Self {
            table: Table::create(&stage.path().join("bars.parquet"))?,
            stage,
            inst: inst.clone(),
            interval,
            tape: TapeHash::default(),
            prior: None,
            from: 0,
            rows: 0,
        })
    }

    pub fn extend(&mut self, bars: impl IntoIterator<Item = Result<Bar>>) -> Result<()> {
        for row in bars {
            let bar = row?;
            validate_next(self.prior, bar, self.interval)?;
            if self.rows == 0 {
                self.from = bar.ts;
            }
            self.tape.push(bar);
            self.table.push(bar)?;
            self.prior = Some(bar);
            self.rows += 1;
        }
        Ok(())
    }

    pub(crate) fn digest(&self) -> String {
        self.tape.hex()
    }

    pub fn finish(self) -> Result<Archive> {
        self.finish_with_replacements(Vec::new())
    }
    pub(crate) fn finish_with_replacements(
        self,
        replacements: Vec<Replacement>,
    ) -> Result<Archive> {
        let to = self.prior.context("行情不可为空")?.ts;
        self.table.finish()?;
        let id = self.tape.id(&self.inst, self.interval)?;
        let archive = Archive {
            replacements,
            id: id.clone(),
            instrument: self.inst,
            interval_secs: self.interval,
            rows: self.rows,
            from: self.from,
            to,
            sha256: hash_file(&self.stage.path().join("bars.parquet"))?,
        };
        write_json(&self.stage.path().join("manifest.json"), &archive)?;
        let root = self
            .stage
            .path()
            .parent()
            .context("缺少归档目录")?
            .to_path_buf();
        let destination = root.join(&id);
        // Logical identity is based on the values and instrument. Equal bars
        // can be observed via different sources. Retain this run's provenance
        // in the job even if the immutable tape already exists.
        if !destination.try_exists()? {
            match self.stage.publish(&destination) {
                Ok(()) => return Ok(archive),
                Err(_) if destination.is_dir() => (),
                Err(err) => return Err(err),
            }
        }
        let mut original = inspect(&root, &id)?;
        original.replacements = archive.replacements;
        Ok(original)
    }
}

pub(crate) fn metadata(root: &Path, id: &str) -> Result<Archive> {
    ensure!(
        id.len() == 64 && id.bytes().all(|v| v.is_ascii_hexdigit()),
        "无效归档 ID"
    );
    let dir = root.join(id);
    let archive: Archive = read_json(&dir.join("manifest.json"))?;
    ensure!(
        archive.id == id && archive.interval_secs > 0 && archive.rows > 0,
        "归档元数据错误"
    );
    Ok(archive)
}

pub fn inspect(root: &Path, id: &str) -> Result<Archive> {
    let archive = metadata(root, id)?;
    ensure!(
        archive.sha256 == hash_file(&root.join(id).join("bars.parquet"))?,
        "归档校验失败"
    );
    Ok(archive)
}

pub fn list(root: &Path) -> Result<Vec<Archive>> {
    let mut items = vec![];
    if !root.exists() {
        return Ok(items);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|v| v.is_ascii_hexdigit()))
        else {
            continue;
        };
        let item: Archive = read_json(&entry.path().join("manifest.json"))?;
        ensure!(item.id == id, "归档目录与清单不一致");
        items.push(item);
    }
    items.sort_by(|a, b| b.to.cmp(&a.to).then(a.id.cmp(&b.id)));
    Ok(items)
}

pub fn open(root: &Path, archive: &Archive) -> Result<impl Iterator<Item = Result<Bar>> + use<>> {
    ensure!(
        archive.id.len() == 64 && archive.id.bytes().all(|v| v.is_ascii_hexdigit()),
        "无效归档 ID"
    );
    let reader =
        SerializedFileReader::new(File::open(root.join(&archive.id).join("bars.parquet"))?)?;
    ensure!(
        reader.metadata().file_metadata().num_rows() == archive.rows as i64,
        "归档条数不符"
    );
    Ok(reader.into_iter().map(|r| decode_bar(r?)))
}

/// Contiguous bars let us address a display window by row number. Replay still
/// verifies the full file and logical tape. A chart only touches relevant groups.
pub fn window(root: &Path, id: &str, before: Option<i64>, limit: usize) -> Result<Vec<Bar>> {
    let mut rows = Vec::new();
    visit_window(root, id, before, limit, |bar| rows.push(bar))?;
    Ok(rows)
}

/// The overview may span years. Do not materialize its entire input just
/// to fold each day down to one OHLCV candle.
pub(crate) fn visit_window(
    root: &Path,
    id: &str,
    before: Option<i64>,
    limit: usize,
    mut visit: impl FnMut(Bar),
) -> Result<()> {
    let meta = metadata(root, id)?;
    let reader = SerializedFileReader::new(File::open(root.join(id).join("bars.parquet"))?)?;
    ensure!(
        reader.metadata().file_metadata().num_rows() == meta.rows as i64,
        "归档条数不符"
    );
    let end = before.map_or(meta.rows, |ts| {
        let gap = ts.saturating_sub(meta.from).max(0) as u64;
        gap.div_ceil(meta.interval_secs as u64).min(meta.rows)
    });
    let start = end.saturating_sub(limit as u64);
    let mut index = start;
    let mut base = 0;
    for i in 0..reader.num_row_groups() {
        if base >= end {
            break;
        }
        let next = base + reader.metadata().row_group(i).num_rows() as u64;
        if next > start {
            let group = reader.get_row_group(i)?;
            for row in group
                .get_row_iter(None)?
                .skip(start.saturating_sub(base) as usize)
                .take((next.min(end) - start.max(base)) as usize)
            {
                let bar = decode_bar(row?)?;
                ensure!(
                    bar.ts == meta.from + (index * meta.interval_secs as u64) as i64,
                    "归档时间索引错误"
                );
                visit(bar);
                index += 1;
            }
        }
        base = next;
    }
    ensure!(index == end, "归档截断");
    Ok(())
}

fn decode_bar(row: Row) -> Result<Bar> {
    let columns = row.into_columns();
    ensure!(columns.len() == 10, "归档格式错误");
    let integer = |i: usize| -> Result<Option<i64>> {
        Ok(match columns[i].1 {
            Field::Null => None,
            Field::Long(n) => Some(n),
            _ => anyhow::bail!("归档整型列错误"),
        })
    };
    let real = |i: usize| -> Result<Option<f64>> {
        Ok(match columns[i].1 {
            Field::Null => None,
            Field::Double(v) => Some(v),
            _ => anyhow::bail!("归档浮点列错误"),
        })
    };
    Ok(Bar {
        ts: integer(0)?.context("缺少 ts")?,
        visible_at: integer(1)?,
        open: real(2)?.context("缺少 open")?,
        high: real(3)?.context("缺少 high")?,
        low: real(4)?.context("缺少 low")?,
        close: real(5)?.context("缺少 close")?,
        volume: real(6)?.context("缺少 volume")?,
        mark: real(7)?,
        liquidity_lots: integer(8)?,
        funding_bps: real(9)?,
    })
}
