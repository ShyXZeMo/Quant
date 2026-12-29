//! Independent compressed batches make appends proportional to the new data.
//! The checkpoint is bound to the full journal chain. Recovery never scans
//! or rewrites previous batches just to process another close.
use crate::{
    backtest::follow::{Head, Part, chain},
    storage::Store,
};
use anyhow::{Context, Result, ensure};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, io::Read};

pub(super) fn pack(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut writer = ZlibEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.finish()?)
}
fn unpack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let mut buf = Vec::new();
    const MAX: u64 = 128 * 1024 * 1024;
    ZlibDecoder::new(bytes)
        .take(MAX + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= MAX, "单次续算记录过大");
    crate::domain::decode(&buf)
}
pub(super) fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub(super) fn load(bytes: &[u8], digest: &str, seed: &str, cursor: i64, step: u32) -> Result<Head> {
    ensure!(hash(bytes) == digest, "自动回测检查点校验失败");
    let head: Head = unpack(bytes)?;
    head.validate(seed, cursor, step)?;
    Ok(head)
}

/// Used only inside a blocking report reader or writer. Keyset paging limits
/// memory even after a long period offline. A cursor pins a consistent prefix.
pub(in crate::workbench) struct Journal {
    pool: sqlx::SqlitePool,
    seed: String,
    offset: i64,
    end: i64,
    chain: String,
    expected: String,
    pending: VecDeque<(i64, Vec<u8>)>,
}
impl Journal {
    pub(in crate::workbench) fn new(
        db: &Store,
        seed: &str,
        offset: i64,
        end: i64,
        chain: String,
        expected: String,
    ) -> Self {
        Self {
            pool: db.app.clone(),
            seed: seed.into(),
            offset,
            end,
            chain,
            expected,
            pending: VecDeque::new(),
        }
    }
    pub(super) fn origin(&self) -> &str {
        &self.chain
    }
    fn read(&mut self) -> Result<Part> {
        if self.pending.is_empty() {
            let page=tokio::runtime::Handle::current().block_on(
                sqlx::query_as("SELECT until,data FROM desk_follow_parts WHERE seed=? AND until>? AND until<=? ORDER BY until LIMIT 16")
                  .bind(&self.seed).bind(self.offset).bind(self.end).fetch_all(&self.pool)
            )?;
            self.pending = page.into();
        }
        let (at, bytes) = self.pending.pop_front().context("续算记录不连续")?;
        let part: Part = unpack(&bytes)?;
        ensure!(
            part.bars.last().is_some_and(|b| b.ts == at) && part.bars.len() == part.steps.len(),
            "续算记录时间或条数错误"
        );
        self.chain = chain(&self.chain, &bytes)?;
        if at == self.end {
            ensure!(self.chain == self.expected, "续算记录校验失败");
        }
        self.offset = at;
        Ok(part)
    }
}
impl Iterator for Journal {
    type Item = Result<Part>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.end {
            return None;
        }
        let result = self.read();
        if result.is_err() {
            self.offset = self.end;
        }
        Some(result)
    }
}

/// Evidence links include the viewed close. A newer close cannot shift pages
/// underneath an inspector that is still open on an older result.
pub(crate) async fn evidence(
    db: &Store,
    a: &crate::workspace::Access,
    key: &str,
    before: u64,
) -> Result<serde_json::Value> {
    use serde_json::{Value, json};
    let (seed, until) = key.split_once('-').context("无效自动回测编号")?;
    let until = until.parse::<i64>()?;
    let (first, total): (i64, i64) = sqlx::query_as(
        "SELECT json_extract(j.summary,'$.signals'),
        coalesce(p.signal_total,json_extract(j.summary,'$.signals'))
        FROM desk_follows f JOIN jobs j ON j.id=f.seed JOIN desk_runs d ON d.job_id=f.seed
        LEFT JOIN desk_follow_parts p ON p.seed=f.seed AND p.until=?1
        WHERE f.workspace=?2 AND f.seed=?3 AND d.hidden=0 AND j.status='completed'
            AND NOT EXISTS(SELECT 1 FROM desk_summary_jobs a WHERE a.job_id=j.id)
        AND (p.until IS NOT NULL OR json_extract(j.summary,'$.end')=?1)",
    )
    .bind(until)
    .bind(&a.workspace)
    .bind(seed)
    .fetch_optional(&db.app)
    .await?
    .context("找不到所选收盘快照")?;
    ensure!(before <= total as u64, "信号分页位置无效");
    let start = before.saturating_sub(100) as i64;
    let stop = before as i64;
    let dir = db.report_path(a, seed).await?.context("原回测报告不可用")?;
    let batches: Vec<(i64, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT signal_total,new_signals,data
        FROM desk_follow_parts WHERE seed=? AND until<=? AND new_signals>0 AND signal_total>?
        AND signal_total-new_signals<? ORDER BY signal_total LIMIT 100",
    )
    .bind(seed)
    .bind(until)
    .bind(start)
    .bind(stop)
    .fetch_all(&db.app)
    .await?;
    tokio::task::spawn_blocking(move || {
        let mut signals: Vec<Value> = Vec::new();
        if start < first {
            let n = first.min(stop);
            let data = super::super::report::earlier(&dir, n as u64)?;
            let prefix = data["signals"].as_array().context("历史信号缺少记录")?;
            let pos = prefix
                .len()
                .checked_sub((n - start) as usize)
                .context("缺少历史信号")?;
            signals.extend_from_slice(&prefix[pos..]);
        }
        for (end, count, bytes) in batches {
            let part: Part = unpack(&bytes)?;
            for (offset, item) in part.steps.into_iter().filter_map(|s| s.signal).enumerate() {
                let index = end - count + offset as i64;
                if (start..stop).contains(&index) {
                    signals.push(json!(item))
                }
            }
        }
        ensure!(signals.len() as i64 == stop - start, "续算信号不完整");
        Ok(json!({"signals":signals,"before":start,"total":total}))
    })
    .await?
}
