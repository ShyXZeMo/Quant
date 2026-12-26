//! Loss-sensitive subscribers use a bounded ordered stream, not the chart's
//! latest-value channel. A short disconnect can be repaired only with a
//! verified overlap of the same public contract. No cross-venue substitution.
use super::{Instrument, Print, Receiver, channel};
use crate::workbench::quotes;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout},
};

pub(in crate::workbench) struct Raw {
    _keep: Receiver,
    stream: broadcast::Receiver<Option<Print>>,
    contract: Instrument,
    ready: VecDeque<Print>,
    last: Option<Print>,
    checked: Instant,
    marks: broadcast::Receiver<Mark>,
    head: Option<Mark>,
    latest_mark: i64,
}

pub(in crate::workbench) fn raw(inst: &Instrument, step: u32) -> Result<Raw> {
    let (_keep, tx) = channel(inst, step, true)?;
    Ok(Raw {
        _keep,
        stream: tx.prints.subscribe(),
        contract: inst.clone(),
        ready: VecDeque::new(),
        last: None,
        checked: Instant::now(),
        marks: tx.marks.subscribe(),
        head: None,
        latest_mark: 0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::workbench) struct Mark {
    pub ms: i64,
    pub price: f64,
}

pub(super) fn mark(symbol: &str, bytes: &[u8], now: i64) -> Result<Option<Mark>> {
    let v: Value = serde_json::from_slice(bytes)?;
    ensure!(
        v["error"].is_null() && v["event"] != "error",
        "交易所拒绝标记价订阅"
    );
    if v["event"] != "update" || v["channel"] != "futures.tickers" {
        return Ok(None);
    }
    let rows = v["result"].as_array().context("标记价格缺少报价")?;
    let row = rows
        .iter()
        .find(|row| row["contract"] == symbol)
        .context("标记价格合约不匹配")?;
    let ms = v["time_ms"].as_i64().context("标记价格缺少时间戳")?;
    let price = numeric(&row["mark_price"])?;
    ensure!(
        (1e-12..=1e12).contains(&price) && (now - 15000..=now + 2000).contains(&ms),
        "标记价格过期或无效"
    );
    Ok(Some(Mark { ms, price }))
}

impl Raw {
    /// Merge by exchange time. Never feed the learner a mark that became
    /// visible after the print/close it is currently evaluating.
    pub fn marks_through(&mut self, through: i64) -> Result<Vec<Mark>> {
        let mut out = Vec::new();
        loop {
            let row = if let Some(v) = self.head.take() {
                v
            } else {
                match self.marks.try_recv() {
                    Ok(v) => v,
                    Err(broadcast::error::TryRecvError::Empty) => break,
                    Err(_) => anyhow::bail!("实时标记价订阅中断或积压"),
                }
            };
            if row.ms > through {
                self.head = Some(row);
                break;
            }
            ensure!(row.ms >= self.latest_mark, "实时标记价时钟倒退");
            self.latest_mark = row.ms;
            out.push(row);
        }
        Ok(out)
    }
    pub fn check_mark(&self, end: i64) -> Result<()> {
        ensure!(
            self.latest_mark > 0 && (1..=15000).contains(&(end - self.latest_mark)),
            "标记价格订阅缺少最近更新，收盘时间 {end}，最近一次更新时间 {}",
            self.latest_mark
        );
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<Print> {
        loop {
            if let Some(p) = self.poll(Duration::from_secs(1)).await? {
                return Ok(p);
            }
        }
    }
    pub async fn poll(&mut self, wait: Duration) -> Result<Option<Print>> {
        if self.ready.is_empty() {
            match timeout(wait, self.stream.recv()).await {
                Ok(Ok(Some(p))) => {
                    if let Some(a) = self.last
                        && self.contract.exchange == "gate"
                    {
                        if p.id <= a.id {
                            return Ok(None);
                        }
                        if p.id != a.id + 1 {
                            self.repair(a, Some(p)).await?;
                        } else {
                            self.ready.push_back(p);
                        }
                    } else {
                        self.ready.push_back(p);
                    }
                }
                Ok(Ok(None) | Err(broadcast::error::RecvError::Lagged(_))) => {
                    if let Some(a) = self.last {
                        self.repair(a, None).await?
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => anyhow::bail!("逐笔订阅已关闭"),
                Err(_) => {
                    if self.checked.elapsed() >= Duration::from_secs(2)
                        && let Some(a) = self.last
                    {
                        self.repair(a, None).await?;
                    }
                }
            }
        }
        if let Some(p) = self.ready.pop_front() {
            ensure!(self.last.is_none_or(|a| p.ms >= a.ms), "逐笔补读时间倒退");
            self.last = Some(p);
            self.checked = Instant::now();
            Ok(Some(p))
        } else {
            Ok(None)
        }
    }
    async fn repair(&mut self, anchor: Print, required: Option<Print>) -> Result<()> {
        ensure!(
            self.contract.exchange == "gate",
            "逐笔连接中断，不能跳过成交记录"
        );
        let url = format!(
            "https://api.gateio.ws/api/v4/futures/usdt/trades?contract={}&limit=1000",
            self.contract.symbol
        );
        let mut last = None;
        for delay in [0, 220, 600] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            let result = timeout(Duration::from_millis(1400), async {
                let bytes = if delay == 0 {
                    quotes::fetch(url.clone(), 1).await?
                } else {
                    quotes::live_tail(url.clone()).await?.into()
                };
                overlap(&self.contract, &bytes, anchor, required)
            })
            .await;
            match result {
                Ok(Ok(rows)) => {
                    self.ready.extend(rows);
                    self.checked = Instant::now();
                    return Ok(());
                }
                Ok(Err(e))
                    if e.downcast_ref::<reqwest::Error>().is_some() && !quotes::temporary(&e) =>
                {
                    return Err(e);
                }
                Ok(Err(e)) => last = Some(e),
                Err(_) => last = Some(anyhow::anyhow!("逐笔补读超时")),
            }
        }
        Err(last.unwrap()).context("逐笔缺口无法核实，停止推进")
    }
}

fn numeric(v: &Value) -> Result<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .context("补读的逐笔数值无效")
}
fn overlap(
    inst: &Instrument,
    bytes: &[u8],
    anchor: Print,
    required: Option<Print>,
) -> Result<Vec<Print>> {
    let rows: Vec<Value> = serde_json::from_slice(bytes)?;
    let index = rows
        .iter()
        .position(|v| v["id"].as_u64() == Some(anchor.id))
        .context("公开成交未覆盖最后一次逐笔记录")?;
    let mut next = anchor.id;
    let mut matched = required.is_none();
    let mut out = vec![];
    let mut time = anchor.ms;
    for row in rows[..=index].iter().rev() {
        let id = row["id"].as_u64().context("缺少补读成交编号")?;
        ensure!(
            id == next && row["contract"] == inst.symbol,
            "补读成交编号或合约不连续"
        );
        next = next.checked_add(1).context("成交编号越界")?;
        if row["is_internal"] == true {
            ensure!(id != anchor.id, "补读锚点为内部成交");
            continue;
        }
        // Some Gate REST responses encode seconds with a fractional part
        // even in create_time_ms. The socket always uses integer milliseconds.
        let v = numeric(&row["create_time_ms"])?;
        let ms = if v < 1e11 {
            (v * 1000.).round() as i64
        } else {
            v.floor() as i64
        };
        let price = numeric(&row["price"])?;
        let volume = numeric(&row["size"])?.abs() * inst.contract_size;
        ensure!(
            price > 0. && volume > 0. && volume.is_finite() && ms >= time,
            "补读成交价格、数量或时间无效"
        );
        let print = Print {
            id,
            ms,
            price,
            volume,
        };
        if id == anchor.id {
            ensure!(print == anchor, "逐笔重叠记录发生变化");
        } else {
            if let Some(p) = required.filter(|p| p.id == id) {
                ensure!(print == p, "补读与实时成交不一致");
                matched = true;
            }
            out.push(print);
        }
        time = ms;
    }
    ensure!(matched, "最新成交仍未发布，无法核实中间成交");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn instrument() -> Instrument {
        Instrument {
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
            tick_size: 0.01,
            lot_size: 0.1,
            contract_size: 0.01,
        }
    }

    #[test]
    fn future_or_stale_marks_cannot_validate_a_close() -> Result<()> {
        let end = 1700000000000;
        let (tx, marks) = broadcast::channel(8);
        let mut raw = Raw {
            _keep: tokio::sync::watch::channel(None).1,
            stream: broadcast::channel(1).1,
            contract: instrument(),
            ready: VecDeque::new(),
            last: None,
            checked: Instant::now(),
            marks,
            head: None,
            latest_mark: 0,
        };
        let quote = |ms| Mark { ms, price: 100. };
        tx.send(quote(end - 15001))?;
        tx.send(quote(end))?;
        assert_eq!(raw.marks_through(end - 1)?, [quote(end - 15001)]);
        assert!(raw.check_mark(end).is_err());
        assert_eq!(raw.marks_through(end)?, [quote(end)]);
        assert!(raw.check_mark(end).is_err());
        raw.check_mark(end + 10000)?;
        tx.send(quote(end - 1))?;
        assert!(raw.marks_through(end + 1).is_err());
        Ok(())
    }

    #[test]
    fn verifies_both_overlap_edges_size_precision_and_all_intervening_ids() {
        let i = instrument();
        let p = |id| Print {
            id,
            price: 100.,
            volume: 0.001,
            ms: 1700000000123,
        };
        let row = |id| json!({"contract":i.symbol,"id":id,"create_time_ms":1700000000.123,"size":"-0.1","price":"100"});
        let bytes = |v: Vec<Value>| serde_json::to_vec(&v).unwrap();
        let valid = bytes(vec![row(3), row(2), row(1)]);
        assert_eq!(overlap(&i, &valid, p(1), Some(p(3))).unwrap(), [p(2), p(3)]);
        for bad in [
            vec![row(3), row(1)],
            vec![row(2), row(1)],
            vec![row(3), row(2)],
            vec![row(3), row(2), row(2), row(1)],
        ] {
            assert!(overlap(&i, &bytes(bad), p(1), Some(p(3))).is_err());
        }
        assert!(overlap(&i, &valid, Print { price: 99., ..p(1) }, Some(p(3))).is_err());
    }
}
