//! Public historical Gate mark prices. No fallback to trades or other
//! venues. Retry a failed page at the same resolution, never a whole year.
use super::{Bar, Cache, Instrument, Result, check_range, ensure, fingerprint, quotes};
use crate::exchange::public::Feed;
use std::time::Duration;

impl Cache {
    pub(in crate::workbench) async fn gate_marks(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<Vec<Bar>> {
        let feed = &Feed::new(inst, step)?;
        self.mark_pages(inst, step, start, end, |a, b| async move {
            let bytes = quotes::window(feed.mark_url(a, b), b).await?;
            feed.decode_marks(&bytes, a, b)
        })
        .await
    }

    async fn mark_pages<F: Future<Output = Result<Vec<Bar>>> + Send>(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
        mut load: impl FnMut(i64, i64) -> F + Send,
    ) -> Result<Vec<Bar>> {
        let width = i64::from(step);
        let now = chrono::Utc::now().timestamp();
        ensure!(
            inst.exchange == "gate"
                && width > 0
                && start >= 1514764800
                && start <= end
                && end <= now
                && start % width == 0
                && end % width == 0
                && end - start <= 10000 * width,
            "历史标记价窗口无效"
        );
        let key = fingerprint(&("gate-marks-v1", &inst.symbol, step))?;
        let mut rows = Vec::new();
        let mut gaps = Vec::new();
        let mut cursor = start;
        for block in self
            .blocks(&key, inst, step, start, end)
            .await?
            .into_values()
        {
            ensure!(block.origins.is_empty(), "标记价格不能使用跨平台行情");
            for b in block
                .rows
                .into_iter()
                .filter(|b| b.ts > start && b.ts <= end)
            {
                ensure!(
                    b.volume == 0. && b.visible() == b.ts && b.ts > cursor,
                    "标记价缓存异常"
                );
                if b.ts > cursor + width {
                    gaps.push((cursor, b.ts - width));
                }
                rows.push(b);
                cursor = b.ts;
            }
        }
        if cursor < end {
            gaps.push((cursor, end));
        }
        let limit = Feed::new(inst, step)?.mark_limit();
        const DELAYS: [u64; 4] = [400, 1200, 2400, 4800];
        let mut size = limit;
        for (left, mut right) in gaps.into_iter().rev() {
            let mut delays = DELAYS.into_iter();
            while right > left {
                let from = left.max(right - size * width);
                let page = match load(from, right).await {
                    Ok(chunk) => {
                        let mut last = from;
                        for b in &chunk {
                            b.validate(step)?;
                            ensure!(
                                b.ts > last
                                    && b.ts <= right
                                    && b.visible() == b.ts
                                    && b.volume == 0.,
                                "Gate 历史标记价包含重复、越界或成交数据"
                            );
                            last = b.ts;
                        }
                        check_range(&chunk, step, from, right).map(|_| chunk)
                    }
                    Err(e) if quotes::temporary(&e) => Err(e),
                    Err(e) => return Err(e),
                };
                let chunk = match page {
                    Ok(v) => v,
                    Err(e) => {
                        let Some(delay) = delays.next() else {
                            return Err(e);
                        };
                        // Change the request bounds as well as backing off. A
                        // failing cached page should not block shorter reads.
                        size = ((right - from) / width / 2).max(1);
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        continue;
                    }
                };
                // Match the public response cache's fresh-publication guard.
                let settled = chunk.partition_point(|b| b.ts <= now - 120);
                self.save(&key, inst, step, &chunk[..settled], &[]).await?;
                rows.extend(chunk);
                right = from;
                size = (size * 2).min(limit);
                delays = DELAYS.into_iter();
            }
        }
        rows.sort_unstable_by_key(|b| b.ts);
        check_range(&rows, step, start, end)?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage::Store, workbench::tape::Source};

    #[tokio::test]
    async fn split_only_failed_mark_pages_and_resume_at_the_original_resolution() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let cache = Cache::workspace(&db, "mark-test").await?;
        let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
        let start = 1_735_689_600;
        let end = start + 8 * 1800;
        let marks = |lo: i64, hi: i64| {
            (lo + 1800..=hi)
                .step_by(1800)
                .map(|ts| Bar {
                    ts,
                    open: 10.,
                    high: 11.,
                    low: 8.,
                    close: 9.,
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let mut attempts = vec![];
        let result = cache
            .mark_pages(&inst, 1800, start, end, |a, b| {
                attempts.push((a, b));
                let n = attempts.len();
                async move {
                    match n {
                        1 => Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into()),
                        2 => Ok(marks(a, b)),
                        _ => anyhow::bail!("permanent failure"),
                    }
                }
            })
            .await;
        assert_eq!(result.unwrap_err().to_string(), "permanent failure");
        let mid = start + 4 * 1800;
        assert_eq!(attempts, [(start, end), (mid, end), (start, mid)]);
        let resumed = cache
            .mark_pages(&inst, 1800, start, end, |a, b| async move {
                assert_eq!((a, b), (start, mid));
                Ok(marks(a, b))
            })
            .await?;
        assert_eq!(resumed, marks(start, end));
        let warm = cache
            .mark_pages(&inst, 1800, start, end, |_, _| async {
                anyhow::bail!("should reuse")
            })
            .await?;
        assert_eq!(warm, resumed);
        let wrong = cache
            .mark_pages(&inst, 1800, end, end + 1800, |a, b| async move {
                let mut bad = marks(a, b);
                bad[0].volume = 42.;
                Ok(bad)
            })
            .await;
        assert!(wrong.unwrap_err().to_string().contains("成交数据"));
        Ok(())
    }
}
