//! Backfill only the missing part of the first one- or five-minute bar. Every
//! page must overlap the next newer data at exactly the same transaction.
//! A partial or unavailable history never makes a partial window tradable.
use super::{Feed, Print, Venue, integer, number};
use crate::market::collector;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::sync::LazyLock;
use tokio::{
    sync::Mutex,
    time::{Duration, Instant, sleep, sleep_until, timeout_at},
};

const PAGE: usize = 1000;
const MAX_PAGES: usize = 6;

// This endpoint allows ten requests per IP per second. Share the budget
// between symbols, including retries. Cancellation does not reserve a slot.
async fn reserve_page() {
    static NEXT: LazyLock<Mutex<Instant>> = LazyLock::new(|| Mutex::new(Instant::now()));
    let mut next = NEXT.lock().await;
    sleep_until(*next).await;
    *next = Instant::now() + Duration::from_millis(110);
}

impl Feed {
    pub(crate) async fn trade_prefix(
        &self,
        first: Print,
        step: u32,
        since: i64,
    ) -> Result<Option<(i64, Vec<Print>)>> {
        if self.venue != Venue::Bitget {
            return Ok(None);
        }
        let width = if step == 300 { 300_000 } else { 60_000 };
        let start = first.ms / width * width;
        if since <= start {
            return Ok(None);
        }
        let symbol = format!("{}USDT", self.base);
        let client = collector::client()?;
        let mut rows = Vec::new();
        let mut anchor = first;
        let deadline = Instant::now() + Duration::from_secs(3);
        for page in 0..MAX_PAGES {
            let before = anchor.id.checked_add(1).context("无效的成交序号")?;
            let url = format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={symbol}&limit={PAGE}&idLessThan={before}"
            );
            let read = || async {
                reserve_page().await;
                let bytes = collector::get(&client, &url).await?;
                decode(&symbol, &bytes)
            };
            let fetch = async {
                let history = read().await?;
                // REST may trail the first WebSocket frame by one publication.
                if page == 0 && history.first() != Some(&anchor) {
                    sleep(Duration::from_millis(250)).await;
                    return read().await;
                }
                Ok(history)
            };
            let Ok(page) = timeout_at(deadline, fetch).await else {
                break;
            };
            let history = page?;
            if prepend(&mut rows, &history, anchor, start)? {
                rows.reverse();
                return Ok(Some((start, rows)));
            }
            anchor = *rows.last().context("逐笔历史没有进展")?;
        }
        // A shared five-minute subscription may already cover a shorter
        // consumer's full minute even if the older pages timed out.
        Ok(complete_minute(first, rows))
    }
}

fn complete_minute(first: Print, mut rows: Vec<Print>) -> Option<(i64, Vec<Print>)> {
    let start = first.ms / 60_000 * 60_000;
    if rows.last()?.ms >= start {
        return None;
    }
    rows.retain(|p| p.ms >= start);
    rows.reverse();
    Some((start, rows))
}

fn decode(symbol: &str, bytes: &[u8]) -> Result<Vec<Print>> {
    let body: Value = serde_json::from_slice(bytes)?;
    ensure!(body["code"] == "00000", "Bitget 逐笔历史暂不可用");
    let data = body["data"].as_array().context("逐笔历史缺少数据")?;
    ensure!(data.len() <= PAGE, "逐笔历史超出页长");
    data.iter()
        .map(|r| {
            ensure!(r["symbol"] == symbol, "逐笔合约不一致");
            let p = Print {
                id: integer(&r["tradeId"])?,
                ms: i64::try_from(integer(&r["ts"])?)?,
                price: number(&r["price"])?,
                volume: number(&r["size"])?,
            };
            p.validate()?;
            Ok(p)
        })
        .collect()
}

fn prepend(older: &mut Vec<Print>, page: &[Print], anchor: Print, start: i64) -> Result<bool> {
    ensure!(
        page.first() == Some(&anchor) && page.len() > 1,
        "逐笔成交衔接未确认"
    );
    let mut previous = anchor;
    for &p in &page[1..] {
        ensure!(
            p.id < previous.id && p.ms <= previous.ms,
            "逐笔历史顺序不连续"
        );
        // Seeing a strictly earlier print proves we did not start halfway
        // through a group with identical timestamps at the minute boundary.
        if p.ms < start {
            return Ok(true);
        }
        older.push(p);
        previous = p;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: i64 = 1_800_000_000_000;
    fn print(id: u64, ms: i64) -> Print {
        Print {
            id,
            ms: START + ms,
            price: 100.0 + id as f64,
            volume: 1.0,
        }
    }
    #[test]
    fn partial_five_minutes_only_cover_a_proven_full_minute() {
        let first = print(6, 124_000);
        let mut rows = vec![print(5, 122_000), print(4, 120_000)];
        assert!(complete_minute(first, rows.clone()).is_none());
        rows.push(print(3, 119_999));
        let (since, tail) = complete_minute(first, rows).unwrap();
        assert_eq!(since, START + 120_000);
        assert_eq!(tail, vec![print(4, 120_000), print(5, 122_000)]);
    }
    #[test]
    fn history_requires_the_same_anchor_under_exact_contract_and_cover_before_boundary()
    -> Result<()> {
        let first = print(6, 12345);
        let mut prefix = vec![];
        assert!(!prepend(
            &mut prefix,
            &[first, print(5, 110), print(4, 0)],
            first,
            START
        )?);
        let prior = print(4, 0);
        assert!(prepend(
            &mut prefix,
            &[prior, print(3, 0), print(2, -1)],
            prior,
            START
        )?);
        assert_eq!(prefix, vec![print(5, 110), print(4, 0), print(3, 0)]);
        for invalid in [
            vec![print(5, 110), print(4, -1)],
            vec![
                Print {
                    price: 99.,
                    ..first
                },
                print(4, -1),
            ],
            vec![first, first],
            vec![first, print(5, 12346)],
            vec![first],
        ] {
            assert!(prepend(&mut vec![], &invalid, first, START).is_err());
        }
        let data=br#"{"code":"00000","data":[{"symbol":"ETHUSDT","tradeId":"6","ts":"1800000012345","price":"106","size":"1"}]}"#;
        assert_eq!(decode("ETHUSDT", data)?, vec![first]);
        assert!(decode("BTCUSDT", data).is_err());
        Ok(())
    }
}
