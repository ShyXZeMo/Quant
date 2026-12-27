//! Verification reads never advance the strategy or its order clock.
use super::{Duration, Feed, Print, Result, TradeUpdate, Trades, ensure, gate, sleep, timeout};
use anyhow::Context;
use futures_util::{StreamExt, stream};
use tokio::sync::broadcast::error::TryRecvError;

/// Inspect a second cursor into the existing ring. The primary subscriber
/// must still receive every later event, including disconnects and markers.
fn observations(tap: &mut Trades) -> Vec<Print> {
    let mut out = vec![];
    for _ in 0..=16384 {
        match tap.try_recv() {
            Ok(Some(TradeUpdate::Market(p))) => out.push(p),
            Ok(_) | Err(TryRecvError::Lagged(_)) => out.clear(),
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    out
}

pub(super) async fn confirm<F: Future<Output = Result<Vec<u8>>>>(
    feed: &Feed,
    anchor: Print,
    required: Print,
    audit: Option<&mut Trades>,
    request: &mut impl FnMut(String) -> F,
) -> Result<Vec<Print>> {
    let mut check = gate::Check::new(feed, anchor, required)?;
    let wait = check.end() * 1000 + 180 - chrono::Utc::now().timestamp_millis();
    ensure!(wait <= 12000, "Gate 逐笔核验时间超出范围");
    if wait > 0 {
        sleep(Duration::from_millis(wait as u64)).await;
    }
    timeout(Duration::from_millis(9000), async {
        // If the live buffer is intact, the only additional request is
        // the independent exchange close. Never use the bar as a fill.
        let mut close = request(check.candle()).await;
        for ms in [180, 480] {
            match &close {
                Ok(data) if !check.published(data)? => {}
                Err(e) if super::quotes::temporary(e) => {}
                _ => break,
            }
            sleep(Duration::from_millis(ms)).await;
            close = request(check.candle()).await;
        }
        let candle = close?;
        ensure!(
            check.published(&candle)?,
            "Gate 逐笔核验缺少已发布的 10 秒收盘"
        );
        if let Some(tap) = audit
            && check.observed(observations(tap))
        {
            if let Ok(confirmed) = check.verify(&candle) {
                return Ok(confirmed);
            }
            // A trade omitted from the stream can appear on the next
            // REST publication. Require the full independent check.
            check = gate::Check::new(feed, anchor, required)?;
        }
        // For a late subscriber read a fixed, already closed interval.
        // Leave a live connection slot free and check in offset order.
        let urls = (0..gate::MAX_PAGES)
            .map(|n| check.page(n))
            .collect::<Vec<_>>();
        let mut pending = stream::iter(urls).map(request).buffered(3);
        while let Some(page) = pending.next().await {
            if check.append(&page?)? {
                return check.verify(&candle);
            }
        }
        anyhow::bail!("Gate 逐笔核验超出分页上限")
    })
    .await
    .context("Gate 逐笔与收盘核验超时")?
}
