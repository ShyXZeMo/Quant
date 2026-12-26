//! Closed windows from verified exchange prints. No synthesized opens,
//! lookahead, cross-exchange repair or private exchange requests.
use super::{Context, Duration, Instrument, Print, Result, ensure, ticks::Stream, timeout};
use crate::{exchange::venue::Venue, workbench::quotes};
use serde_json::Value;

pub(in crate::workbench) struct Markets {
    pub execution: Stream,
    pub signal: Option<Stream>,
}
impl Markets {
    pub async fn new(contract: &Instrument, signal: &Instrument, step: u32) -> Result<Self> {
        let (execution, signal) = tokio::try_join!(Stream::subscribe(contract, step), async {
            if contract.exchange == signal.exchange {
                Ok(None)
            } else {
                Stream::subscribe(signal, step).await.map(Some)
            }
        })?;
        Ok(Self { execution, signal })
    }
    pub fn start(&self, step: i64) -> i64 {
        // Allow at least a full mark publication before arming, even if
        // subscription completes milliseconds before the next boundary.
        let latest = std::iter::once(&self.execution)
            .chain(&self.signal)
            .filter_map(|s| s.next.map(|p| p.ms))
            .fold(super::now_ms(), i64::max);
        ((latest + 2000) / 1000 / step + 1) * step
    }
    pub async fn align(&mut self, start: i64, step: i64) -> Result<(f64, f64, f64)> {
        let wait = (start * 1000 - super::now_ms()).max(0);
        let timeout_ms = (wait + (step * 1000 - 500).max(3500)) as u64;
        let (p, s) = timeout(Duration::from_millis(timeout_ms), async {
            tokio::try_join!(self.execution.align(start), async {
                if let Some(s) = &mut self.signal {
                    s.align(start).await.map(Some)
                } else {
                    Ok(None)
                }
            })
        })
        .await
        .context("启动边界缺少连续逐笔行情")??;
        Ok((p.0, p.1, s.unwrap_or(p).1))
    }
    pub async fn read(&mut self) -> Result<()> {
        if let Some(s) = &mut self.signal {
            tokio::try_join!(self.execution.read(), s.read())?;
        } else {
            self.execution.read().await?;
        }
        Ok(())
    }
    pub fn awaiting_link(&self) -> bool {
        std::iter::once(&self.execution)
            .chain(&self.signal)
            .any(|s| s.next.is_none() && s.raw.awaiting_link())
    }
    pub fn next(&self) -> Option<(Print, bool)> {
        let a = self.execution.next?;
        if let Some(s) = &self.signal {
            let b = s.next?;
            // End a tie with the confirmation feed so an earlier print
            // on the account market cannot fill a just-observed signal.
            if b.ms < a.ms {
                return Some((b, true));
            }
        }
        Some((a, false))
    }
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n > 0.)
        .context("历史成交价格无效")
}
fn integer(v: &Value) -> Result<i64> {
    v.as_i64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("历史成交时间或编号无效")
}
fn last_price(rows: &[Value], symbol: &str, start: i64, end: i64, bitget: bool) -> Result<f64> {
    let mut found = None;
    for r in rows {
        let (stamp, id, price) = if bitget {
            ensure!(r["symbol"] == symbol, "回踩历史合约不符");
            (
                integer(&r["ts"])?,
                integer(&r["tradeId"])?,
                number(&r["price"])?,
            )
        } else {
            (integer(&r["T"])?, integer(&r["a"])?, number(&r["p"])?)
        };
        ensure!((start..end).contains(&stamp), "回踩历史成交不在目标窗口");
        if found.is_none_or(|(ms, n, _)| (stamp, id) > (ms, n)) {
            found = Some((stamp, id, price));
        }
    }
    Ok(found.context("回踩历史窗口无成交")?.2)
}

/// Query at most one lookback point when a pullback occurs before a full
/// live lookback has elapsed. Never substitute a later close or another venue.
pub(super) async fn historical_close(inst: &Instrument, end: i64) -> Result<f64> {
    let v = inst.exchange.parse::<Venue>()?;
    let symbol = v.contract(&inst.symbol)?;
    let hi = end * 1000;
    let lo = hi - 10000;
    match v {
        Venue::Gate if end % 10 == 0 => Ok(quotes::closed(inst, 10, end - 10).await?.close),
        Venue::Gate => {
            let window =
                crate::exchange::public::history::Window::new(v, &inst.symbol, end - 5, 5)?;
            let bytes = quotes::window(window.url(), end).await?;
            window.confirmed_close(&bytes)
        }
        Venue::Okx => {
            let rows = quotes::historical(inst, 1, end - 10, end).await?;
            Ok(rows
                .last()
                .filter(|b| b.ts == end)
                .context("OKX 回踩收盘数据不完整")?
                .close)
        }
        Venue::Bitget => {
            let url = format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={symbol}&startTime={lo}&endTime={}&limit=100",
                hi - 1
            );
            let body: Value = serde_json::from_slice(&quotes::window(url, end).await?)?;
            ensure!(body["code"] == "00000", "Bitget 回踩历史查询失败");
            last_price(
                body["data"].as_array().context("Bitget 缺少历史成交")?,
                &symbol,
                lo,
                hi,
                true,
            )
        }
        Venue::Binance => {
            // The endpoint orders old-to-new. If full, narrow the window;
            // returning a truncated page's last trade would bias the close.
            let mut since = lo;
            for _ in 0..6 {
                let url = format!(
                    "https://fapi.binance.com/fapi/v1/aggTrades?symbol={symbol}&startTime={since}&endTime={}&limit=1000",
                    hi - 1
                );
                let data: Vec<Value> = serde_json::from_slice(&quotes::window(url, end).await?)?;
                let price = last_price(&data, &symbol, since, hi, false)?;
                if data.len() < 1000 {
                    return Ok(price);
                }
                let last = integer(&data.last().unwrap()["T"])?;
                if last <= since {
                    break;
                }
                since = last;
            }
            anyhow::bail!("Binance 回踩历史窗口未完整覆盖")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn lookback_closes_follow_market_time_and_cannot_see_future_trades() {
        let a = json!({"symbol":"X","ts":"9999","tradeId":"5","price":"102"});
        let b = json!({"symbol":"X","ts":"9999","tradeId":"4","price":"101"});
        assert_eq!(
            last_price(&[a.clone(), b], "X", 0, 10000, true).unwrap(),
            102.
        );
        assert!(last_price(&[a], "Y", 0, 10000, true).is_err());
        let row = json!({"a":1,"p":"200","T":10000});
        assert!(last_price(&[row], "X", 0, 10000, false).is_err());
    }
}
