//! Recorded broker replies have explicit completeness. Absence never implies a fill.
use crate::{
    domain::valid_id,
    engine::{Account, Receipt},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub format: String,
    pub batches: Vec<Batch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub ts: i64,
    pub status: Status,
    #[serde(default)]
    pub fills: Vec<ExternalFill>,
    #[serde(default)]
    pub positions: Option<[i64; 2]>,
    #[serde(default)]
    pub resting: Option<BTreeMap<u64, i64>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Complete,
    Unknown,
    Reconciled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExternalFill {
    pub id: String,
    pub receipt: Receipt,
}

impl Recording {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.format == "quantxzemo.receipts.v1", "未知回执格式");
        let mut prev = 0;
        for batch in &self.batches {
            ensure!(batch.ts > prev, "回执批次需要按采样时间严格递增");
            ensure!(
                batch.status != Status::Unknown || batch.fills.is_empty(),
                "未知状态不能附带已确认成交"
            );
            ensure!(
                batch.status != Status::Reconciled
                    || (batch.positions.is_some() && batch.resting.is_some()),
                "对账需要实际持仓和所有剩余委托"
            );
            prev = batch.ts;
        }
        Ok(())
    }

    /// A restart must not accept a changed receipt under the old identifier,
    /// or quietly drop a previously accepted fill from the recording.
    pub(super) async fn verify_prefix(&self, db: &SqlitePool, through: i64) -> Result<()> {
        let history: Vec<(String, i64, String)> =
            sqlx::query_as("SELECT external_id,accepted,payload FROM receipts WHERE accepted<=?")
                .bind(through)
                .fetch_all(db)
                .await?;
        let mut recorded = HashMap::new();
        for batch in self.batches.iter().take_while(|b| b.ts <= through) {
            for item in &batch.fills {
                if let Some((_, prior)) = recorded.get(&item.id) {
                    ensure!(*prior == &item.receipt, "历史回执 ID 内容冲突");
                } else {
                    recorded.insert(&item.id, (batch.ts, &item.receipt));
                }
            }
        }
        ensure!(
            recorded.len() == history.len(),
            "录制回执与已入账成交数量不符"
        );
        for (id, ts, text) in history {
            let (accepted, item) = recorded.get(&id).context("缺少已入账回执")?;
            ensure!(
                *accepted == ts && serde_json::to_string(item)? == text,
                "已入账回执或接收时间发生变化"
            );
        }
        Ok(())
    }

    pub fn at(&self, ts: i64) -> Option<&Batch> {
        self.batches
            .binary_search_by_key(&ts, |b| b.ts)
            .ok()
            .map(|idx| &self.batches[idx])
    }
}

impl Batch {
    pub async fn unseen(&self, db: &SqlitePool) -> Result<Vec<ExternalFill>> {
        let mut accepted = vec![];
        let mut observed = HashMap::new();
        for item in &self.fills {
            ensure!(valid_id(&item.id), "回执标识无效");
            let text = serde_json::to_string(&item.receipt)?;
            if let Some(prior) = observed.insert(item.id.clone(), text.clone()) {
                ensure!(prior == text, "同批回执 ID 内容冲突");
                continue;
            }
            let prior: Option<String> =
                sqlx::query_scalar("SELECT payload FROM receipts WHERE external_id=?")
                    .bind(&item.id)
                    .fetch_optional(db)
                    .await?;
            if let Some(prior) = prior {
                ensure!(text == prior, "历史回执 ID 内容冲突");
            } else {
                accepted.push(item.clone());
            }
        }
        accepted.sort_by_key(|row| (row.receipt.visible_at, row.receipt.at));
        Ok(accepted)
    }

    /// Compare the exchange snapshot after fills, before sending the next set of intents.
    pub fn reconcile(&self, account: &Account) -> Result<()> {
        if let Some(positions) = self.positions {
            let actual = crate::domain::Side::BOTH.map(|s| account.lots(s));
            ensure!(actual == positions, "对账持仓数量不一致");
        }
        if let Some(resting) = &self.resting {
            let expected: BTreeMap<_, _> =
                account.orders().map(|o| (o.id, o.remaining())).collect();
            ensure!(&expected == resting, "对账未成交委托不一致");
        }
        Ok(())
    }
}

pub(super) async fn save_fills(
    conn: &mut SqliteConnection,
    ts: i64,
    rows: &[ExternalFill],
) -> Result<()> {
    for item in rows {
        let r = &item.receipt;
        let id = i64::try_from(r.order_id).context("委托 ID 越界")?;
        sqlx::query("INSERT INTO receipts(external_id,order_id,accepted,payload) VALUES(?,?,?,?)")
            .bind(&item.id)
            .bind(id)
            .bind(ts)
            .bind(serde_json::to_string(r)?)
            .execute(&mut *conn)
            .await?;
        let update = sqlx::query(
            "UPDATE intents SET remaining=remaining-?1,
                status=CASE WHEN remaining=?1 THEN 'filled' ELSE 'partial' END
                WHERE id=?2 AND remaining>=?1 AND status IN ('pending','partial','unknown')",
        )
        .bind(r.lots)
        .bind(id)
        .execute(&mut *conn)
        .await?;
        ensure!(update.rows_affected() == 1, "账本委托不存在或已结清");
    }
    Ok(())
}
