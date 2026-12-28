//! Freeze an entire research input under its queue lease. Public candles
//! arrive in UTC calendar months, independent of Parquet row group boundaries.
use super::{Source, sample};
use crate::{
    domain::Instrument,
    market::archive::{self, Archive},
    storage::Store,
    workbench::{history, replay::check_range},
    workspace::Access,
};
use anyhow::{Context, Result};
use tokio::task::spawn_blocking;

pub(in crate::workbench) struct Freeze<'a> {
    pub store: &'a Store,
    pub access: &'a Access,
    pub progress: &'a crate::jobs::Preparation,
    pub cache: Option<&'a history::cache::Cache>,
}

impl Source {
    pub(in crate::workbench) async fn freeze(
        self,
        input: Freeze<'_>,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<Archive> {
        let Freeze {
            store: db,
            access,
            progress,
            cache,
        } = input;
        let root = progress
            .scratch()
            .map(|dir| dir.to_owned())
            .unwrap_or_else(|| db.workspace(&access.workspace))
            .join("inputs");
        let store = db.clone();
        let instrument = inst.clone();
        let archive = if let Source::File {
            root: base,
            archive: meta,
        } = &self
        {
            let base = base.clone();
            let id = meta.id.clone();
            let original = spawn_blocking(move || archive::inspect(&base, &id)).await??;
            if start == original.from - i64::from(step) && end == original.to {
                progress.add(original.rows, 0);
                return Ok(original);
            }
            Some(original)
        } else {
            None
        };

        // No database or backup lock is held during network requests. The
        // staging path stays private until the last interval has been checked.
        static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _slot = if matches!(self, Source::Public) {
            Some(DOWNLOADS.acquire().await?)
        } else {
            None
        };
        let mut writer =
            spawn_blocking(move || archive::Writer::new(&root, &instrument, step)).await??;
        let mut cursor = start;
        // Parquet must be written in increasing time order. Stage the newer
        // months in the existing, resumable hour cache before writing the
        // oldest part. Never count or attribute the cached second read twice.
        let first_end = if let (Source::Public, Some(cache)) = (&self, cache) {
            let first_end = history::next_month(start)?.min(end);
            let mut at = end;
            while at > first_end {
                let from = history::month_start(at - 1)?.max(first_end);
                let (data, hits) = cache.bars(inst, step, from, at, &mut vec![]).await?;
                progress.add(hits, data.len() as u64 - hits);
                progress.loaded(from);
                at = from;
            }
            first_end
        } else {
            end
        };
        let mut replacements: Vec<_> = archive
            .iter()
            .flat_map(|m| m.replacements.iter())
            .filter_map(|r| r.clipped(start, end))
            .collect();
        while cursor < end {
            // Yield between bounded chunks on local inputs too. Cancelling a
            // multi-year sample drops the private writer after at most one chunk.
            let (until, bars, reused) = match &self {
                Source::Public => {
                    let until = history::next_month(cursor)?.min(end);
                    let (bars, reused) = cache
                        .context("缺少历史分段存储")?
                        .bars(inst, step, cursor, until, &mut replacements)
                        .await?;
                    (until, bars, reused)
                }
                Source::File {
                    root: base,
                    archive: meta,
                } => {
                    let width = i64::from(step);
                    let len = ((end - cursor) / width).min(65536);
                    let until = cursor + len * width;
                    let base = base.clone();
                    let id = meta.id.clone();
                    let bars = spawn_blocking(move || {
                        archive::window(&base, &id, Some(until + 1), len as usize)
                    })
                    .await??;
                    (until, bars, len as u64)
                }
                Source::Sample => {
                    let until = (cursor + 7 * 86400).min(end);
                    let symbol = inst.symbol.clone();
                    let bars =
                        spawn_blocking(move || sample(&symbol, cursor, until, step).collect())
                            .await?;
                    (until, bars, 0)
                }
            };
            let count = bars.len() as u64;
            writer = spawn_blocking(move || -> Result<_> {
                check_range(&bars, step, cursor, until).context("交易采样期行情不完整")?;
                writer.extend(bars.into_iter().map(Ok))?;
                Ok(writer)
            })
            .await??;
            if cursor < first_end {
                progress.add(reused, count - reused);
                if matches!(self, Source::Public) {
                    progress.loaded(cursor);
                }
            }
            cursor = until;
        }
        spawn_blocking(move || {
            let _guard = store.write_guard()?;
            history::cache::coalesce(&mut replacements);
            writer.finish_with_replacements(replacements)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn leap_month_windows_keep_identity_and_gaps_never_publish() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let split = temp.path().join("monthly");
        let full = temp.path().join("full");
        let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
        let start = crate::workbench::replay::parse("2024-01-31T23:58")?;
        let end = crate::workbench::replay::parse("2024-03-01T00:03")?;
        let feb = history::next_month(start)?;
        let march = history::next_month(feb)?;
        assert_eq!(march - feb, 29 * 86400);
        let window = |start, end| sample(&inst.symbol, start, end, 60).map(Ok);
        {
            let mut broken = archive::Writer::new(&split, &inst, 60)?;
            broken.extend(window(start, feb))?;
            assert!(broken.extend(window(feb + 60, march)).is_err());
        }
        assert_eq!(std::fs::read_dir(&split)?.count(), 0);
        let mut stream = archive::Writer::new(&split, &inst, 60)?;
        for (from, to) in [(start, feb), (feb, march), (march, end)] {
            stream.extend(window(from, to))?;
        }
        let streamed = stream.finish()?;
        let regular = archive::create(&full, &inst, 60, window(start, end))?;
        assert_eq!(streamed.id, regular.id);
        assert_eq!(streamed.rows, 29 * 1440 + 5);
        assert_eq!(streamed.sha256, regular.sha256);
        Ok(())
    }
}
