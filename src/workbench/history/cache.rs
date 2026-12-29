//! Per-workspace closed public candles. The cache is disposable and never an
//! order feed or an input to a running strategy. Research freezes its own
//! verified Parquet snapshot before the engine can see any prices.
pub(super) mod daily;
mod deals;
mod gate;
pub(in crate::workbench) mod interest;
mod marks;
mod observations;
pub(super) use observations::verified_prints;
mod published;
use super::quotes;
use crate::{
    domain::{Bar, Instrument, fingerprint},
    market::archive::Replacement,
    storage::{Store, database},
    workbench::replay::check_range,
    workspace::Access,
};
use anyhow::{Result, ensure};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::{collections::BTreeMap, io::Read};

const DAY: i64 = 86400;

#[derive(Clone, Copy)]
enum Series {
    Futures(u32),
    Spot,
}

// Bound the rewrite on each close to at most 360 bars, even on the 10 s feed.
const HOUR: i64 = 3600;
#[derive(Clone)]
pub(crate) struct Cache {
    pool: SqlitePool,
    gate_months: std::path::PathBuf,
    pub(super) backfill: crate::market::sources::Backfill,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Block {
    rows: Vec<Bar>,
    origins: Vec<Replacement>,
}

impl Block {
    fn pack(&self) -> Result<Vec<u8>> {
        let mut stream = ZlibEncoder::new(Vec::new(), Compression::fast());
        serde_json::to_writer(&mut stream, self)?;
        Ok(stream.finish()?)
    }
    fn unpack(bytes: &[u8], day: i64, span: i64, inst: &Instrument, step: u32) -> Result<Self> {
        let mut decoded = Vec::new();
        ZlibDecoder::new(bytes)
            .take(4 * 1024 * 1024)
            .read_to_end(&mut decoded)?;
        let mut block: Self = serde_json::from_slice(&decoded)?;
        let mut last = day;
        for bar in &block.rows {
            bar.validate(step)?;
            ensure!(bar.ts > last && bar.ts <= day + span, "缓存行情时间异常");
            last = bar.ts;
        }
        for r in &block.origins {
            ensure!(
                r.symbol == inst.symbol
                    && r.step == step
                    && r.from >= day
                    && r.to <= day + span
                    && r.from < r.to
                    && (r.to - r.from) == r.rows as i64 * i64::from(step),
                "缓存补源区间错误"
            );
        }
        // Retire only old ten-second substitutes that could assign a
        // grouped or empty second to the open, on both read and merge. The
        // immutable archive in an existing report is never read through here.
        if step == 10 && block.origins.iter().any(Replacement::legacy_aggregation) {
            let mut old = block
                .origins
                .iter()
                .filter(|r| r.legacy_aggregation())
                .map(|r| (r.from, r.to))
                .collect::<Vec<_>>();
            old.sort_unstable();
            let mut old = old.into_iter().peekable();
            block.rows.retain(|b| {
                while old.peek().is_some_and(|&(_, end)| end < b.ts) {
                    old.next();
                }
                !old.peek().is_some_and(|&(start, _)| start < b.ts)
            });
            block.origins.retain(|r| !r.legacy_aggregation());
        }
        Ok(block)
    }

    fn substituted(&self, close: i64) -> bool {
        self.origins.iter().any(|r| r.from < close && close <= r.to)
    }

    // A native close takes precedence over a substitute in an overlapping
    // daily/hourly block, regardless of database row or writer order.
    fn promote(&mut self, index: usize, bar: Bar, origins: &[Replacement], step: u32) {
        let covers = |r: &Replacement| r.from < bar.ts && bar.ts <= r.to;
        let Some(i) = self.origins.iter().position(covers) else {
            return;
        };
        if origins.iter().any(covers) {
            return;
        }
        let prior = self.origins.swap_remove(i);
        self.origins
            .extend(prior.clipped(prior.from, bar.ts - i64::from(step)));
        self.origins.extend(prior.clipped(bar.ts, prior.to));
        self.rows[index] = bar;
    }

    fn insert(&mut self, rows: &[Bar], origins: &[Replacement], step: u32) {
        let existing = self.rows.len();
        if rows.is_empty() {
            return;
        }
        if existing == 0 {
            self.rows.extend_from_slice(rows);
            let start = rows[0].ts - i64::from(step);
            let end = rows.last().unwrap().ts;
            self.origins
                .extend(origins.iter().filter_map(|r| r.clipped(start, end)));
            return;
        }
        for row in rows {
            if let Ok(index) = self.rows[..existing].binary_search_by_key(&row.ts, |r| r.ts) {
                self.promote(index, *row, origins, step);
                continue;
            }
            self.rows.push(*row);
            self.origins.extend(
                origins
                    .iter()
                    .filter_map(|r| r.clipped(row.ts - i64::from(step), row.ts)),
            );
        }
        self.rows.sort_unstable_by_key(|r| r.ts);
        coalesce(&mut self.origins);
    }
}

fn slot(bar: &Bar) -> i64 {
    (bar.ts - 1) / HOUR * HOUR
}

// Compact adjacent pieces after splitting at midnight or at a cached edge.
pub(crate) fn coalesce(changes: &mut Vec<Replacement>) {
    changes.sort_unstable_by(|a, b| {
        (
            &a.symbol,
            &a.target,
            a.spot,
            a.aggregation,
            a.step,
            &a.exchange,
            a.from,
        )
            .cmp(&(
                &b.symbol,
                &b.target,
                b.spot,
                b.aggregation,
                b.step,
                &b.exchange,
                b.from,
            ))
    });
    changes.dedup_by(|next, prior| {
        // The same input can warm an indicator and drive the execution clock.
        // Count the union, even if two readers started at different times.
        if prior.to >= next.from
            && prior.target == next.target
            && prior.spot == next.spot
            && prior.aggregation == next.aggregation
            && prior.symbol == next.symbol
            && prior.step == next.step
            && prior.step > 0
            && prior.exchange == next.exchange
        {
            prior.to = prior.to.max(next.to);
            prior.rows = (prior.to - prior.from) as u64 / u64::from(prior.step);
            true
        } else {
            false
        }
    });
    changes.sort_unstable_by_key(|r| r.from);
}

impl Cache {
    pub(crate) async fn open(store: &Store, a: &Access) -> Result<Self> {
        Self::workspace(store, &a.workspace).await
    }

    pub(crate) async fn workspace(store: &Store, workspace: &str) -> Result<Self> {
        let path = store.workspace(workspace).join("cache/market-v1.sqlite3");
        let db = database::connect(&path, 2).await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS candles(
            feed TEXT NOT NULL, day INTEGER NOT NULL, data BLOB NOT NULL,
            PRIMARY KEY(feed,day)) WITHOUT ROWID",
        )
        .execute(&db)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS candle_chunks(
            feed TEXT NOT NULL, slot INTEGER NOT NULL, data BLOB NOT NULL,
            PRIMARY KEY(feed,slot)) WITHOUT ROWID",
        )
        .execute(&db)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS spot_hours(
            feed TEXT NOT NULL, ts INTEGER NOT NULL, price REAL NOT NULL,
            PRIMARY KEY(feed,ts)) WITHOUT ROWID",
        )
        .execute(&db)
        .await?;
        Ok(Self {
            pool: db,
            gate_months: path.with_file_name("gate-months"),
            backfill: Default::default(),
        })
    }

    pub(in crate::workbench) fn with_backfill(
        mut self,
        backfill: crate::market::sources::Backfill,
    ) -> Self {
        self.backfill = backfill;
        self
    }

    /// A fitted model is derived from exactly the same donors as its input
    /// candles. Keep the old identity for the automatic policy only.
    pub(in crate::workbench) fn policy_key(&self, key: &str) -> Result<String> {
        if self.backfill.automatic() {
            Ok(key.to_owned())
        } else {
            fingerprint(&("gap-policy-v1", key, &self.backfill))
        }
    }

    pub(in crate::workbench) fn excluding(
        &self,
        omit: &crate::exchange::venue::MarketGroup,
    ) -> Self {
        self.clone().with_backfill(self.backfill.excluding(omit))
    }

    // Basis strategies need two synchronized hourly spot closes. These are
    // single prices, kept separate from perpetual OHLCV and never substituted.
    pub(crate) async fn spot<F: Future<Output = Result<BTreeMap<i64, f64>>>>(
        &self,
        inst: &Instrument,
        start: i64,
        end: i64,
        fetch: impl Fn(i64, i64) -> F,
    ) -> Result<BTreeMap<i64, f64>> {
        ensure!(
            start % 3600 == 0
                && end % 3600 == 0
                && start <= end
                && end <= chrono::Utc::now().timestamp(),
            "基差现货区间未结束或时间错位"
        );
        let key = fingerprint(&("spot-v1", &inst.exchange, &inst.symbol))?;
        let mut prices: BTreeMap<i64, f64> = sqlx::query_as::<_, (i64, f64)>(
            "SELECT ts,price FROM spot_hours WHERE feed=? AND ts>? AND ts<=? ORDER BY ts",
        )
        .bind(&key)
        .bind(start)
        .bind(end)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .filter(|(t, p)| t % 3600 == 0 && (1e-12..=1e12).contains(p))
        .collect();
        let mut cursor = start;
        while cursor < end {
            if prices.contains_key(&(cursor + 3600)) {
                cursor += 3600;
                continue;
            }
            let stop = prices
                .range((cursor + 3600)..)
                .next()
                .map_or(end, |(&t, _)| t - 3600)
                .min(cursor + 96 * 3600);
            let batch = fetch(cursor, stop).await?;
            ensure!(
                batch.len() as i64 == (stop - cursor) / 3600
                    && batch.iter().all(|(&t, p)| t > cursor
                        && t <= stop
                        && t % 3600 == 0
                        && (1e-12..=1e12).contains(p)),
                "基差现货行情未覆盖整个时段"
            );
            let mut query =
                sqlx::QueryBuilder::new("INSERT OR REPLACE INTO spot_hours(feed,ts,price) ");
            query.push_values(&batch, |mut b, (&ts, &price)| {
                b.push_bind(&key).push_bind(ts).push_bind(price);
            });
            query.build().execute(&self.pool).await?;
            prices.extend(batch);
            cursor = stop;
        }
        Ok(prices)
    }

    async fn blocks(
        &self,
        key: &str,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<BTreeMap<i64, Block>> {
        // The previous version's daily cache stays readable, with no migration
        // or network cost. A corrupt block is a miss, never a partial input.
        let parts: Vec<(i64,i64,Vec<u8>)> = sqlx::query_as(
            "SELECT day,86400,data FROM candles WHERE feed=?1 AND day>=?2 AND day<?3
             UNION ALL SELECT slot,3600,data FROM candle_chunks WHERE feed=?1 AND slot>=?4 AND slot<?3",
        )
        .bind(key)
        .bind(start / DAY * DAY)
        .bind(end)
        .bind(start / HOUR * HOUR)
        .fetch_all(&self.pool)
        .await?;
        let inst = inst.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let mut out = BTreeMap::<i64, Block>::new();
            for (at, span, bytes) in parts {
                let Ok(b) = Block::unpack(&bytes, at, span, &inst, step) else {
                    continue;
                };
                for bars in b.rows.chunk_by(|l, r| slot(l) == slot(r)) {
                    if bars[0].ts <= end && bars.last().unwrap().ts > start {
                        out.entry(slot(&bars[0]))
                            .or_default()
                            .insert(bars, &b.origins, step);
                    }
                }
            }
            out
        })
        .await?)
    }

    async fn save(
        &self,
        key: &str,
        inst: &Instrument,
        step: u32,
        rows: &[Bar],
        origins: &[Replacement],
    ) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // Downloads happen outside this transaction. Reread just the affected
        // hours under the writer lock to avoid dropping a parallel append.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let stored: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT slot,data FROM candle_chunks WHERE feed=? AND slot BETWEEN ? AND ?",
        )
        .bind(key)
        .bind(slot(&rows[0]))
        .bind(slot(rows.last().unwrap()))
        .fetch_all(&mut *tx)
        .await?;
        let (inst, rows, origins) = (inst.clone(), rows.to_vec(), origins.to_vec());
        let payload = tokio::task::spawn_blocking(move || {
            let mut previous = stored.into_iter().collect::<BTreeMap<_, _>>();
            rows.chunk_by(|l, r| slot(l) == slot(r))
                .map(|bars| {
                    let at = slot(&bars[0]);
                    let mut block = previous
                        .remove(&at)
                        .and_then(|b| Block::unpack(&b, at, HOUR, &inst, step).ok())
                        .unwrap_or_default();
                    block.insert(bars, &origins, step);
                    Ok((at, block.pack()?))
                })
                .collect::<Result<Vec<_>>>()
        })
        .await??;
        for group in payload.chunks(200) {
            let mut query =
                sqlx::QueryBuilder::new("INSERT OR REPLACE INTO candle_chunks(feed,slot,data) ");
            query.push_values(group, |mut b, (at, bytes)| {
                b.push_bind(key).push_bind(*at).push_bind(bytes);
            });
            query.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// A chart replay may reuse a complete set of same-venue observations.
    /// Never treat a substitute from a research fallback as native prices.
    pub(crate) async fn native(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
    ) -> Result<Option<Vec<Bar>>> {
        ensure!(
            matches!(step, 10 | 60 | 300) && start < end && end - start <= DAY,
            "图表补算缓存参数无效"
        );
        let key = fingerprint(&("research-v1", inst, step))?;
        let key = crate::workbench::feeds::cache_key(key)?;
        let blocks = self.blocks(&key, inst, step, start, end).await?;
        let mut rows = Vec::new();
        for b in blocks.into_values() {
            if b.origins.iter().any(|r| r.clipped(start, end).is_some()) {
                return Ok(None);
            }
            rows.extend(b.rows.into_iter().filter(|v| v.ts > start && v.ts <= end));
        }
        Ok(check_range(&rows, step, start, end).is_ok().then_some(rows))
    }

    pub(crate) async fn bars(
        &self,
        inst: &Instrument,
        step: u32,
        start: i64,
        end: i64,
        changes: &mut Vec<Replacement>,
    ) -> Result<(Vec<Bar>, u64)> {
        let base = if step == 30 { 10 } else { step };
        // The multi-venue reader can hold an HTTP transfer and a DB
        // merge state. Keep that future out of each nested worker frame.
        let (bars, cached) = Box::pin(self.range(
            inst,
            Series::Futures(base),
            start,
            end,
            changes,
            |lo, hi| async move {
                let mut origins = vec![];
                let bars =
                    super::research::research_bars(self, inst, base, lo, hi, &mut origins).await?;
                Ok((bars, origins))
            },
        ))
        .await?;
        if base == step {
            Ok((bars, cached))
        } else {
            Ok((
                crate::workbench::tape::aggregate(bars, base, step, start, end),
                cached / 3,
            ))
        }
    }

    /// Historical model inputs use a separate namespace. A substituted
    /// spot price must never appear in perpetual or native chart data.
    pub(in crate::workbench) async fn spot_bars(
        &self,
        inst: &Instrument,
        from: i64,
        to: i64,
        changes: &mut Vec<Replacement>,
    ) -> Result<Vec<Bar>> {
        let (rows, _) = self
            .range(inst, Series::Spot, from, to, changes, |lo, hi| {
                super::research::spot_bars(&self.backfill, inst, lo, hi)
            })
            .await?;
        Ok(rows)
    }

    async fn range<F: Future<Output = Result<(Vec<Bar>, Vec<Replacement>)>>>(
        &self,
        inst: &Instrument,
        series: Series,
        start: i64,
        end: i64,
        changes: &mut Vec<Replacement>,
        mut fetch: impl FnMut(i64, i64) -> F,
    ) -> Result<(Vec<Bar>, u64)> {
        let (label, step) = match series {
            Series::Futures(period) => ("research-v1", period),
            Series::Spot => ("research-spot-v1", 300),
        };
        let w = i64::from(step);
        ensure!(
            matches!(step, 10 | 60 | 300)
                && start >= 1514764800
                && start % w == 0
                && end % w == 0
                && start <= end
                && end <= chrono::Utc::now().timestamp()
                && end - start <= 32 * DAY,
            "无效分段行情范围"
        );
        let key = fingerprint(&(label, inst, step))?;
        let key = if matches!(series, Series::Spot) {
            key
        } else {
            crate::workbench::feeds::cache_key(key)?
        };
        let mut blocks = self.blocks(&key, inst, step, start, end).await?;
        // Share genuine observations across every policy. Keep custom
        // substitutions in their own ordered namespace, never the native
        // cache or another strategy's automatic fallback.
        let overlay = if !self.backfill.automatic() {
            for block in blocks.values_mut().filter(|b| !b.origins.is_empty()) {
                let origins = std::mem::take(&mut block.origins);
                block
                    .rows
                    .retain(|b| !origins.iter().any(|r| r.from < b.ts && b.ts <= r.to));
            }
            let selected = self.policy_key(&key)?;
            if !self.backfill.candidates(&inst.exchange, step).is_empty() {
                for (at, b) in self.blocks(&selected, inst, step, start, end).await? {
                    if b.origins
                        .iter()
                        .all(|r| self.backfill.allows(&inst.exchange, step, &r.exchange))
                        && b.rows.iter().all(|row| b.substituted(row.ts))
                    {
                        blocks
                            .entry(at)
                            .or_default()
                            .insert(&b.rows, &b.origins, step);
                    }
                }
            }
            Some(selected)
        } else {
            None
        };
        let fresh = if inst.exchange == "gate" {
            let spot = matches!(series, Series::Spot);
            let native = published::refresh(
                &mut blocks,
                step,
                spot,
                start..end,
                chrono::Utc::now().timestamp(),
                |from, to| super::research::published_gate(self, inst, step, from, to, spot),
            )
            .await?;
            self.save(&key, inst, step, &native, &[]).await?;
            native.len()
        } else {
            0
        };
        let mut data = Vec::with_capacity(((end - start) / w) as usize);
        let mut cursor = start;
        let mut gaps = vec![];
        let offset = changes.len();
        for b in blocks.values() {
            for row in b.rows.iter().filter(|b| b.ts > start && b.ts <= end) {
                if row.ts > cursor + w {
                    gaps.push((cursor, row.ts - w))
                }
                data.push(*row);
                cursor = row.ts;
            }
            changes.extend(b.origins.iter().filter_map(|r| r.clipped(start, end)));
        }
        if cursor < end {
            gaps.push((cursor, end))
        }
        let reused = (data.len() - fresh) as u64;
        for (lo, hi) in gaps {
            let (more, mut origins) = fetch(lo, hi).await?;
            ensure!(
                origins
                    .iter()
                    .all(|r| self.backfill.allows(&inst.exchange, step, &r.exchange)),
                "跨所补价来源不符合本次跨平台补齐设置"
            );
            check_range(&more, step, lo, hi)?;
            if let Some(ref overlay) = overlay
                && !origins.is_empty()
            {
                origins.sort_unstable_by_key(|r| r.from);
                let mut ranges = origins.iter().peekable();
                let (alternatives, native): (Vec<_>, Vec<_>) =
                    more.iter().copied().partition(|b| {
                        while ranges.peek().is_some_and(|r| r.to < b.ts) {
                            ranges.next();
                        }
                        ranges.peek().is_some_and(|r| r.from < b.ts)
                    });
                self.save(&key, inst, step, &native, &[]).await?;
                self.save(overlay, inst, step, &alternatives, &origins)
                    .await?;
            } else {
                self.save(&key, inst, step, &more, &origins).await?;
            }
            changes.extend(origins);
            data.extend(more);
        }
        for r in &mut changes[offset..] {
            r.target = Some(inst.exchange.clone());
        }
        data.sort_unstable_by_key(|b| b.ts);
        check_range(&data, step, start, end)?;
        Ok((data, reused))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        market::archive::Aggregation,
        workbench::tape::{Source, sample},
    };
    #[tokio::test]
    async fn spot_cache_requests_only_unseen_closed_hours_and_isolates_contracts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = Store::open(root.path()).await?;
        let access = Access {
            workspace: "delta".into(),
            role: "editor".into(),
        };
        let inst = Source::Sample.instrument("gate", "ETH_USDT").await?;
        let btc = Source::Sample.instrument("gate", "BTC_USDT").await?;
        let cache = Cache::open(&db, &access).await?;
        let calls = std::sync::Mutex::new(vec![]);
        let fetch = |lo: i64, hi: i64| {
            calls.lock().unwrap().push((lo, hi));
            async move { Ok((lo + 3600..=hi).step_by(3600).map(|t| (t, 12.5)).collect()) }
        };
        let t = 1_699_920_000;
        cache.spot(&inst, t + 3600, t + 10800, fetch).await?;
        let extended = cache.spot(&inst, t, t + 14400, fetch).await?;
        assert_eq!(extended.len(), 4);
        cache.spot(&inst, t, t + 14400, fetch).await?;
        cache.spot(&btc, t, t + 14400, fetch).await?;
        assert_eq!(
            *calls.lock().unwrap(),
            [
                (t + 3600, t + 10800),
                (t, t + 3600),
                (t + 10800, t + 14400),
                (t, t + 14400)
            ]
        );
        assert!(
            cache
                .spot(&inst, t + 14400, t + 18000, |_, _| async {
                    Ok(BTreeMap::new())
                })
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn different_priorities_share_only_native_candles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let shared = Cache::workspace(&db, "orders").await?;
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let t = crate::workbench::replay::parse("2025-01-01")?;
        let original: Vec<_> = sample("ETH_USDT", t, t + 180, 60).collect();
        let mut fit_keys = vec![];
        assert_eq!(shared.policy_key("fit")?, "fit");
        for (i, order) in [["binance", "okx"], ["okx", "binance"], ["binance", "okx"]]
            .into_iter()
            .enumerate()
        {
            let reader =
                shared
                    .clone()
                    .with_backfill(crate::market::sources::Backfill::from_profile(
                        &serde_json::json!({"backfill_exchanges":order}),
                    )?);
            fit_keys.push(reader.policy_key("fit")?);
            if i == 2 {
                assert_ne!(fit_keys[0], fit_keys[1]);
                assert_eq!(fit_keys[0], fit_keys[2]);
            }
            let mut changes = vec![];
            let mut expected = original.clone();
            expected[1].volume += if i == 1 { 3. } else { 8. };
            let (bars, hits) = reader
                .range(
                    &inst,
                    Series::Futures(60),
                    t,
                    t + 180,
                    &mut changes,
                    |lo, hi| {
                        let mut part = expected.clone();
                        assert!(i < 2, "same priority must reuse the cached donor");
                        if i == 1 {
                            assert_eq!((lo, hi), (t + 60, t + 120));
                            part = vec![part[1]];
                        }
                        let r = Replacement {
                            target: None,
                            spot: false,
                            aggregation: None,
                            exchange: order[0].into(),
                            symbol: inst.symbol.clone(),
                            from: t + 60,
                            to: t + 120,
                            step: 60,
                            rows: 1,
                        };
                        async move { Ok((part, vec![r])) }
                    },
                )
                .await?;
            assert_eq!(hits, [0, 2, 3][i]);
            assert_eq!(bars, expected);
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].target.as_deref(), Some("bitget"));
            assert_eq!(changes[0].exchange, order[0]);
        }
        assert!(shared.native(&inst, 60, t, t + 180).await?.is_none());
        db.app.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn contract_reader_rechecks_only_substituted_closes_and_promotes_native_prices()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let shared = Cache::workspace(&db, "contract").await?;
        let strict = shared
            .clone()
            .with_backfill(crate::market::sources::Backfill::from_profile(
                &serde_json::json!({"backfill_exchanges":[]}),
            )?);
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let t = crate::workbench::replay::parse("2025-01-01")?;
        let original: Vec<_> = sample("ETH_USDT", t, t + 180, 60).collect();
        let mut mixed = original.clone();
        mixed[1].volume += 10.;
        let replacement = Replacement {
            target: None,
            spot: false,
            aggregation: None,
            symbol: inst.symbol.clone(),
            exchange: "binance".into(),
            from: t + 60,
            to: t + 120,
            rows: 1,
            step: 60,
        };
        let key = fingerprint(&("research-v1", &inst, 60_u32))?;
        shared
            .save(&key, &inst, 60, &mixed, std::slice::from_ref(&replacement))
            .await?;
        let mut sources = vec![];
        let series = Series::Futures(60);
        let result = strict
            .range(&inst, series, t, t + 180, &mut sources, |_, _| {
                let v = replacement.clone();
                let bar = mixed[1];
                async move { Ok((vec![bar], vec![v])) }
            })
            .await;
        assert!(result.unwrap_err().to_string().contains("跨所补价"));
        assert!(sources.is_empty());
        let (actual, hits) = strict
            .range(&inst, series, t, t + 180, &mut sources, |lo, hi| {
                assert_eq!((lo, hi), (t + 60, t + 120));
                let bar = original[1];
                async move { Ok((vec![bar], vec![])) }
            })
            .await?;
        assert_eq!(hits, 2);
        assert_eq!(actual, original);
        let (again, hits) = shared
            .range(&inst, series, t, t + 180, &mut sources, |_, _| async {
                anyhow::bail!("native prices should be cached")
            })
            .await?;
        assert_eq!(again, original);
        assert_eq!(hits, 3);
        assert!(sources.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn old_aggregations_expire_without_losing_native_or_checked_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let cache = Cache::workspace(&db, "old-print-time").await?;
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let start = crate::workbench::replay::parse("2025-01-01")?;
        let end = start + 60;
        let series = Series::Futures(10);
        let original = sample("ETH_USDT", start, end, 10).collect::<Vec<_>>();
        let segment = |from: i64, to: i64, exchange: &str, aggregation: bool| Replacement {
            target: None,
            spot: false,
            aggregation: aggregation.then_some(match exchange {
                "okx" => Aggregation::ActiveSeconds,
                _ => Aggregation::Trades,
            }),
            symbol: "ETH_USDT".into(),
            exchange: exchange.into(),
            from: start + from,
            to: start + to,
            rows: ((to - from) / 10) as u64,
            step: 10,
        };
        let old = vec![
            segment(40, 50, "binance", false),
            segment(30, 40, "okx", true),
            segment(10, 30, "binance", false),
        ];
        let key = fingerprint(&("research-v1", &inst, 10_u32))?;
        cache.save(&key, &inst, 10, &original, &old).await?;
        assert!(!serde_json::to_string(&old[0])?.contains("aggregation"));
        assert!(segment(30, 40, "okx", false).legacy_aggregation());
        let mut changes = vec![];
        let mut calls = vec![];
        let (result, count) = cache
            .range(&inst, series, start, end, &mut changes, |lo, hi| {
                calls.push((lo - start, hi - start));
                let span = segment(lo - start, hi - start, "binance", true);
                async move {
                    let mut rows = sample("ETH_USDT", lo, hi, 10).collect::<Vec<_>>();
                    for b in &mut rows {
                        b.volume += 80.;
                    }
                    Ok((rows, vec![span]))
                }
            })
            .await?;
        assert_eq!(count, 3);
        assert_eq!(calls, [(10, 30), (40, 50)]);
        for i in [0, 3, 5] {
            assert_eq!(result[i], original[i]);
        }
        for i in [1, 2, 4] {
            assert_ne!(result[i].volume, original[i].volume);
        }
        let mut next = vec![];
        let (later, reused) = cache
            .range(&inst, series, start, end, &mut next, |_, _| async {
                anyhow::bail!("重复下载")
            })
            .await?;
        assert_eq!(reused, 6);
        assert_eq!(later, result);
        coalesce(&mut changes);
        coalesce(&mut next);
        assert_eq!(changes, next);
        assert_eq!(
            next,
            [
                segment(10, 30, "binance", true),
                segment(30, 40, "okx", true),
                segment(40, 50, "binance", true)
            ]
            .map(|mut r| {
                r.target = Some(inst.exchange.clone());
                r
            })
        );
        assert!(cache.native(&inst, 10, start, end).await?.is_none());
        assert_eq!(
            cache.native(&inst, 10, start, start + 10).await?.unwrap(),
            original[..1]
        );
        let mut mixed = vec![
            segment(0, 10, "binance", false),
            segment(10, 20, "binance", true),
        ];
        coalesce(&mut mixed);
        assert_eq!(mixed.len(), 2);
        Ok(())
    }

    #[test]
    fn overlapping_research_inputs_report_each_substituted_close_once() {
        let piece = |exchange: &str, from, to| Replacement {
            target: None,
            aggregation: None,
            spot: false,
            exchange: exchange.into(),
            symbol: "ETH_USDT".into(),
            from,
            to,
            step: 60,
            rows: ((to - from) / 60) as u64,
        };
        let mut spans = vec![
            piece("okx", 60, 180),
            piece("okx", 120, 180),
            piece("bitget", 300, 360),
            piece("okx", 0, 120),
            piece("okx", 180, 240),
            piece("okx", 360, 420),
        ];
        coalesce(&mut spans);
        assert_eq!(
            spans,
            vec![
                piece("okx", 0, 240),
                piece("bitget", 300, 360),
                piece("okx", 360, 420)
            ]
        );
    }

    #[tokio::test]
    async fn spot_and_futures_caches_never_exchange_prices_or_provenance() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path()).await?;
        let cache = Cache::workspace(&db, "spotcheck").await?;
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let start = 1_700_000_100;
        let end = start + 600;
        let mut all = vec![];
        for (series, spot) in [(Series::Futures(300), false), (Series::Spot, true)] {
            let price = if spot { 10. } else { 11. };
            let mut records = vec![];
            let (rows, count) = cache
                .range(
                    &inst,
                    series,
                    start,
                    end,
                    &mut records,
                    |lo, hi| async move {
                        let bars = (1..=2)
                            .map(|i| Bar {
                                ts: lo + i * 300,
                                open: price,
                                high: price,
                                low: price,
                                close: price,
                                volume: 1.,
                                ..Bar::default()
                            })
                            .collect();
                        let change = Replacement {
                            target: None,
                            aggregation: None,
                            spot,
                            exchange: "binance".into(),
                            symbol: "ETH_USDT".into(),
                            from: lo,
                            to: hi,
                            step: 300,
                            rows: 2,
                        };
                        Ok((bars, vec![change]))
                    },
                )
                .await?;
            assert_eq!(count, 0);
            assert_eq!(rows[0].close, price);
            let (again, reused) = cache
                .range(&inst, series, start, end, &mut all, |_, _| async {
                    panic!("unexpected fetch")
                })
                .await?;
            assert_eq!(reused, 2);
            assert_eq!(again, rows);
        }
        coalesce(&mut all);
        assert_eq!(all.len(), 2);
        assert_ne!(all[0].spot, all[1].spot);
        let legacy = serde_json::to_value(all.iter().find(|r| !r.spot).unwrap())?;
        assert!(legacy.get("spot").is_none());
        assert!(!serde_json::from_value::<Replacement>(legacy)?.spot);
        assert!(cache.native(&inst, 300, start, end).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn daily_legacy_cache_and_concurrent_appends_preserve_every_close() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = Store::open(temp.path()).await?;
        let a = Access {
            workspace: "legacy".into(),
            role: "editor".into(),
        };
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let cache = Cache::open(&db, &a).await?;
        let second = Cache::open(&db, &a).await?;
        let key = fingerprint(&("research-v1", &inst, 10_u32))?;
        let day = crate::workbench::replay::parse("2025-01-01")?;
        let t = day + 23 * HOUR;
        let all = sample("ETH_USDT", t - 20, t + 50, 10).collect::<Vec<_>>();
        let past = Block {
            rows: all[..3].to_vec(),
            origins: vec![Replacement {
                target: None,
                aggregation: Some(Aggregation::ActiveSeconds),
                spot: false,
                exchange: "okx".into(),
                symbol: inst.symbol.clone(),
                from: t - 20,
                to: t + 10,
                rows: 3,
                step: 10,
            }],
        }
        .pack()?;
        sqlx::query("INSERT INTO candles(feed,day,data) VALUES(?,?,?)")
            .bind(&key)
            .bind(day)
            .bind(&past)
            .execute(&cache.pool)
            .await?;
        let (l, r) = tokio::join!(
            cache.save(&key, &inst, 10, &all[3..6], &[]),
            second.save(&key, &inst, 10, &all[5..], &[])
        );
        l?;
        r?;
        let mut changes = vec![];
        let (rows, reused) = cache
            .range(
                &inst,
                Series::Futures(10),
                t - 20,
                t + 50,
                &mut changes,
                |_, _| async { anyhow::bail!("重复下载已缓存的行情") },
            )
            .await?;
        assert_eq!(rows, all);
        assert_eq!(reused, 7);
        coalesce(&mut changes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].rows, 3);
        let previous: Vec<u8> = sqlx::query_scalar("SELECT data FROM candles WHERE feed=?")
            .bind(&key)
            .fetch_one(&cache.pool)
            .await?;
        assert_eq!(past, previous);
        let bytes: Vec<u8> = sqlx::query_scalar("SELECT data FROM candle_chunks WHERE feed=?")
            .bind(&key)
            .fetch_one(&cache.pool)
            .await?;
        assert_eq!(Block::unpack(&bytes, t, HOUR, &inst, 10)?.rows, all[3..]);
        Ok(())
    }

    #[tokio::test]
    async fn closed_blocks_resume_only_the_gaps_and_keep_provenance() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = Store::open(temp.path()).await?;
        let a = Access {
            workspace: "cache".into(),
            role: "editor".into(),
        };
        let inst = Source::Sample.instrument("bitget", "ETH_USDT").await?;
        let cache = Cache::open(&db, &a).await?;
        let start = crate::workbench::replay::parse("2025-01-04T23:58")?;
        let calls = std::sync::Mutex::new(vec![]);
        let fetch = |lo: i64, hi: i64| {
            calls.lock().unwrap().push((lo, hi));
            async move {
                Ok((
                    sample("ETH_USDT", lo, hi, 60).collect(),
                    vec![Replacement {
                        target: None,
                        aggregation: None,
                        spot: false,
                        exchange: "binance".into(),
                        symbol: "ETH_USDT".into(),
                        from: lo,
                        to: hi,
                        step: 60,
                        rows: ((hi - lo) / 60) as u64,
                    }],
                ))
            }
        };
        cache
            .range(
                &inst,
                Series::Futures(60),
                start,
                start + 300,
                &mut vec![],
                fetch,
            )
            .await?;
        drop(cache);
        let cache = Cache::open(&db, &a).await?;
        let mut origins = vec![];
        let (got, reused) = cache
            .range(
                &inst,
                Series::Futures(60),
                start - 120,
                start + 420,
                &mut origins,
                fetch,
            )
            .await?;
        assert_eq!(reused, 5);
        assert_eq!(
            got,
            sample("ETH_USDT", start - 120, start + 420, 60).collect::<Vec<_>>()
        );
        assert_eq!(
            *calls.lock().unwrap(),
            [
                (start, start + 300),
                (start - 120, start),
                (start + 300, start + 420)
            ]
        );
        coalesce(&mut origins);
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0].rows, 9);
        let (_, reused) = cache
            .range(
                &inst,
                Series::Futures(60),
                start - 120,
                start + 420,
                &mut vec![],
                fetch,
            )
            .await?;
        assert_eq!(reused, 9);
        let unused = Source::Sample.instrument("okx", "ETH_USDT").await?;
        assert_eq!(
            cache
                .range(
                    &unused,
                    Series::Futures(60),
                    start,
                    start + 60,
                    &mut vec![],
                    fetch
                )
                .await?
                .1,
            0
        );
        sqlx::query("UPDATE candle_chunks SET data=x'00' WHERE slot=?")
            .bind(start / HOUR * HOUR)
            .execute(&cache.pool)
            .await?;
        assert_eq!(
            cache
                .range(
                    &inst,
                    Series::Futures(60),
                    start,
                    start + 300,
                    &mut vec![],
                    fetch
                )
                .await?
                .1,
            3
        );
        assert_eq!(calls.lock().unwrap().last(), Some(&(start, start + 120)));
        Ok(())
    }
}
