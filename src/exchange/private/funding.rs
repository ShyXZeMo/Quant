//! Read-only access to the exact verified USDT account. Only fixed venue GET
//! routes and the signed funding notification subscription are exposed.
use super::{Client, Venue, amount};
use crate::market::funding::{Cash, Proof, boundary};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
mod stream;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(crate) struct Billing {
    api: Arc<Client>,
    contract: String,
}

impl Billing {
    pub(crate) fn new(
        api: Arc<Client>,
        venue: Venue,
        symbol: &str,
        environment: &str,
    ) -> Result<Self> {
        ensure!(
            api.venue == venue && environment == if api.demo { "demo" } else { "live" },
            "资金流水账户环境不符"
        );
        Ok(Self {
            api,
            contract: venue.contract(symbol)?,
        })
    }

    /// An empty response is never a receipt. Never infer a funding fee
    /// by subtracting two wallet balances or using total trading P&L.
    pub(crate) async fn statement(
        &self,
        at: i64,
        previous: Option<[u8; 32]>,
    ) -> Result<Option<Cash>> {
        let now = chrono::Utc::now().timestamp_millis();
        ensure!(boundary(at) && at <= now / 1000, "资金流水时间无效");
        let from = at * 1000;
        let until = (from + 3599999).min(now);
        let name = &self.contract;
        let venue = self.api.venue;
        let (path, query) = match venue {
            Venue::Gate => (
                "/api/v4/futures/usdt/account_book",
                format!(
                    "contract={name}&type=fund&from={at}&to={}&limit=100",
                    until / 1000
                ),
            ),
            Venue::Binance => (
                "/fapi/v1/income",
                format!(
                    "symbol={name}&incomeType=FUNDING_FEE&startTime={from}&endTime={until}&limit=100"
                ),
            ),
            Venue::Okx => (
                if now - from >= 6 * 86400000 {
                    "/api/v5/account/bills-archive"
                } else {
                    "/api/v5/account/bills"
                },
                format!(
                    "instType=SWAP&instId={name}&ccy=USDT&type=8&begin={from}&end={until}&limit=100"
                ),
            ),
            Venue::Bitget => (
                "/api/v3/account/financial-records",
                format!(
                    "category=USDT-FUTURES&coin=USDT&startTime={from}&endTime={until}&limit=100"
                ),
            ),
        };
        let mut acc = Entries::default();
        let mut page = query.clone();
        for _ in 0..32 {
            let data = self.api.get(path, &page).await?;
            let list = if venue == Venue::Bitget {
                &data["list"]
            } else {
                &data
            };
            let rows = list.as_array().context("资金流水列表未就绪")?;
            for r in rows {
                acc.add(venue, name, from, until, r)?;
            }
            if venue == Venue::Bitget
                && let Some(cursor) = data["cursor"].as_str().filter(|c| !c.is_empty())
            {
                ensure!(
                    cursor.len() <= 128
                        && cursor
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "资金流水分页标记无效"
                );
                let next = format!("{query}&cursor={cursor}");
                ensure!(page != next && !rows.is_empty(), "资金流水分页重复");
                page = next;
                continue;
            }
            ensure!(
                rows.len() < 100 || venue == Venue::Bitget,
                "资金流水可能未覆盖该期"
            );
            if let Some(digest) = previous
                && !acc.includes(digest)
            {
                anyhow::bail!("资金流水不含已入账的原始记录")
            }
            let mut cash = acc.cash(Proof::AccountBook)?;
            if let Some(c) = &mut cash {
                c.full_hour = now >= from + 3600000;
            }
            return Ok(cash);
        }
        anyhow::bail!("资金流水分页超过限制")
    }
}

fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

#[derive(Default)]
struct Entries(BTreeMap<String, (i64, f64)>);
impl Entries {
    fn credit(&mut self, id: String, ms: i64, change: f64) -> Result<()> {
        ensure!(
            !id.trim().is_empty() && id.len() <= 160 && change.is_finite() && change.abs() <= 1e15,
            "资金流水金额或编号无效"
        );
        if let Some(old) = self.0.insert(id, (ms, change)) {
            ensure!(old == (ms, change), "资金流水编号对应多笔不同金额");
        }
        Ok(())
    }
    fn add(&mut self, venue: Venue, symbol: &str, from: i64, until: i64, r: &Value) -> Result<()> {
        let (id, ts, change) = match venue {
            Venue::Gate => {
                if r["type"] != "fund"
                    || r["contract"] != symbol
                    || (!r["currency"].is_null() && r["currency"] != "USDT")
                {
                    return Ok(());
                }
                let time = amount(&r["time"])?;
                ensure!((1.0..=253402300799.).contains(&time), "资金流水时间无效");
                (
                    &r["id"],
                    Some((time * 1000.).floor() as i64),
                    amount(&r["change"])?,
                )
            }
            Venue::Binance => {
                if r["incomeType"] != "FUNDING_FEE" || r["symbol"] != symbol || r["asset"] != "USDT"
                {
                    return Ok(());
                }
                (&r["tranId"], number(&r["time"]), amount(&r["income"])?)
            }
            Venue::Okx => {
                if r["instType"] != "SWAP"
                    || r["instId"] != symbol
                    || r["ccy"] != "USDT"
                    || r["type"] != "8"
                    || !matches!(r["subType"].as_str(), Some("173" | "174"))
                {
                    return Ok(());
                }
                // Isolated bills can have zero available balance change.
                let pnl = if r["pnl"].is_null() || r["pnl"] == "" {
                    None
                } else {
                    Some(amount(&r["pnl"])?)
                };
                let delta = if let Some(p) = pnl.filter(|p| *p != 0.) {
                    p
                } else {
                    amount(&r["balChg"])?
                };
                ensure!(
                    delta == 0. || (delta < 0.) == (r["subType"] == "173"),
                    "资金费流水方向不符"
                );
                (&r["billId"], number(&r["ts"]), delta)
            }
            Venue::Bitget => {
                if r["category"] != "USDT-FUTURES" || r["coin"] != "USDT" || r["symbol"] != symbol {
                    return Ok(());
                }
                let sign = match r["type"].as_str() {
                    Some("CONTRACT_MAIN_SETTLE_FEE_USER_IN" | "MARGIN_SETTLE_FEE_USER_IN") => 1.,
                    Some("CONTRACT_MAIN_SETTLE_FEE_USER_OUT" | "MARGIN_SETTLE_FEE_USER_OUT") => -1.,
                    _ => return Ok(()),
                };
                (
                    &r["id"],
                    number(&r["ts"]),
                    sign * amount(&r["amount"])?.abs(),
                )
            }
        };
        let ms = ts.context("资金流水缺少记账时点")?;
        if !(from..=until).contains(&ms) {
            return Ok(());
        }
        let key = id
            .as_str()
            .map(str::to_owned)
            .or_else(|| Some(id.as_u64()?.to_string()))
            .context("资金流水缺少可核实编号")?;
        self.credit(key, ms, change)
    }
    fn fingerprint(hash: &mut Sha256, id: &str, ms: i64, change: f64) {
        hash.update((id.len() as u64).to_be_bytes());
        hash.update(id.as_bytes());
        hash.update(ms.to_be_bytes());
        hash.update(change.to_bits().to_be_bytes());
    }
    fn includes(&self, previous: [u8; 32]) -> bool {
        self.0.iter().any(|(id, &(ms, n))| {
            let mut hash = Sha256::new();
            Self::fingerprint(&mut hash, id, ms, n);
            <[u8; 32]>::from(hash.finalize()) == previous
        })
    }
    fn cash(&self, proof: Proof) -> Result<Option<Cash>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        ensure!(self.0.len() <= 100, "资金费流水超过核验范围");
        let mut hash = Sha256::new();
        let mut posted_ms = 0;
        let mut amount = 0.;
        for (id, (ms, n)) in &self.0 {
            Self::fingerprint(&mut hash, id, *ms, *n);
            posted_ms = posted_ms.max(*ms);
            amount -= *n;
        }
        ensure!(
            amount.is_finite() && amount.abs() <= 1e15,
            "资金费流水总额无效"
        );
        Ok(Some(Cash {
            amount,
            posted_ms,
            proof,
            full_hour: false,
            rows: self.0.len() as u32,
            reference: hash.finalize().into(),
        }))
    }
}
