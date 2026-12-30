//! A closed composite-price candle is shared by all live graphs on this
//! pair. This transport never supplies a trading price. REST is used for
//! bootstrapping or a missing close, never an in-progress quote.
use super::{Index, Market, quote, quotes};
use crate::domain::Bar;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

type Book = [Option<Bar>; 4];
type Pairs = HashMap<(tokio::runtime::Id, String, String), Weak<watch::Receiver<Book>>>;
static PAIRS: LazyLock<Mutex<Pairs>> = LazyLock::new(Default::default);

pub(in crate::workbench::calibration) struct Watch(Arc<watch::Receiver<Book>>);

impl Watch {
    pub(in crate::workbench::calibration) fn new(i: &Index) -> Result<Self> {
        let main = &i.symbol;
        let peer = i.reference.as_ref().context("组合定价缺少参照")?;
        ensure!(
            quotes::symbol_ok(main) && quotes::symbol_ok(peer) && main != peer,
            "组合定价合约无效"
        );
        let pair = (
            tokio::runtime::Handle::current().id(),
            main.clone(),
            peer.clone(),
        );
        let mut pairs = PAIRS.lock().unwrap();
        pairs.retain(|_, s| s.strong_count() != 0);
        if let Some(rx) = pairs.get(&pair).and_then(Weak::upgrade) {
            return Ok(Self(rx));
        }
        let (tx, rx) = watch::channel([None; 4]);
        let rx = Arc::new(rx);
        pairs.insert(pair, Arc::downgrade(&rx));
        let main = main.replace('_', "");
        let peer = peer.replace('_', "");
        for spot in [true, false] {
            let tx = tx.clone();
            let names = [main.clone(), peer.clone()];
            tokio::spawn(async move {
                let mut failures = 0u32;
                loop {
                    let started = tokio::time::Instant::now();
                    tokio::select! {
                        _=tx.closed()=>return,
                        _=socket(&tx,&names,spot)=>{}
                    }
                    if started.elapsed().as_secs() > 60 {
                        failures = 0;
                    }
                    let wait = crate::workbench::recovery::socket_delay(failures);
                    failures = failures.saturating_add(1);
                    eprintln!(
                        "market_socket venue=binance channel=klines spot={spot} symbols={names:?} attempt={failures} retry_ms={}",
                        wait.as_millis()
                    );
                    tokio::select! {
                        _=tx.closed()=>return,
                        _=sleep(wait)=>{}
                    }
                }
            });
        }
        Ok(Self(rx))
    }

    pub(in crate::workbench::calibration) async fn advance(&self, m: &mut Market, end: i64) {
        if end % 60 != 0 {
            return;
        }
        let mut rx = (*self.0).clone();
        let _ = timeout(Duration::from_millis(1100), async {
            loop {
                let latest = *rx.borrow_and_update();
                if merge(m, end, latest) || rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }
}

// Only consecutive verified closes can extend a cursor. An older, missing
// or out-of-order window is left to the ordinary bounded range loader.
fn merge(m: &mut Market, end: i64, rows: Book) -> bool {
    let mut ready = true;
    let sources = [
        (&mut m.minute, 60),
        (&mut m.asset, 300),
        (&mut m.relative, 300),
        (&mut m.quoted, 300),
    ];
    for ((bars, step), bar) in sources.into_iter().zip(rows) {
        if end % step != 0 || bars.last().is_none_or(|v| v[0] != (end - step) as f64) {
            continue;
        }
        if let Some(b) = bar.filter(|b| b.ts == end) {
            bars.push(quote(b));
        } else {
            ready = false
        }
    }
    ready
}

fn decode(row: &Value, names: &[String; 2], spot: bool) -> Option<(usize, Bar)> {
    let e = &row["data"];
    let k = &e["k"];
    if e["e"] != "kline" || k["x"] != true || k["s"] != e["s"] {
        return None;
    }
    let name = k["s"].as_str()?;
    let (slot, step) = match (spot, k["i"].as_str()?) {
        (false, "1m") if name == names[0] => (0, 60),
        (false, "5m") if name == names[0] => (1, 300),
        (false, "5m") if name == names[1] => (2, 300),
        (true, "5m") if name == names[0] => (3, 300),
        _ => return None,
    };
    let start = k["t"].as_i64()?;
    let end = start.checked_add(i64::from(step) * 1000)?;
    if k["T"].as_i64()? != end - 1
        || start % 1000 != 0
        || end > Utc::now().timestamp_millis() + 2000
    {
        return None;
    }
    let price = |key: &str| k[key].as_str()?.parse::<f64>().ok();
    let b = Bar {
        ts: end / 1000,
        open: price("o")?,
        high: price("h")?,
        low: price("l")?,
        close: price("c")?,
        volume: price("v")?,
        ..Default::default()
    };
    b.validate(step).ok()?;
    Some((slot, b))
}

async fn socket(tx: &watch::Sender<Book>, names: &[String; 2], spot: bool) -> Result<()> {
    let [main, peer] = names.each_ref().map(|s| s.to_ascii_lowercase());
    let url = if spot {
        format!("wss://stream.binance.com:9443/stream?streams={main}@kline_5m")
    } else {
        format!(
            "wss://fstream.binance.com/market/stream?streams={main}@kline_1m/{main}@kline_5m/{peer}@kline_5m"
        )
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(16384))
        .max_frame_size(Some(16384));
    let (mut ws, _) = timeout(
        Duration::from_secs(8),
        connect_async_with_config(url, Some(config), true),
    )
    .await??;
    while let Some(frame) = timeout(Duration::from_secs(45), ws.next()).await? {
        match frame? {
            Message::Text(raw) => {
                let row: Value = serde_json::from_str(&raw)?;
                if let Some((slot, b)) = decode(&row, names, spot) {
                    tx.send_if_modified(|book| {
                        if book[slot].is_some_and(|v| v.ts >= b.ts) {
                            return false;
                        }
                        book[slot] = Some(b);
                        true
                    });
                }
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_closed_contiguous_rows_from_the_requested_market_can_advance() {
        let names = ["ETHUSDT".to_owned(), "BTCUSDT".to_owned()];
        let end = 1704067200;
        let mut e = json!({"data":{"e":"kline","s":names[0],"k":{"s":names[0],"i":"1m","x":true,
            "t":(end-60)*1000_i64,"T":end*1000_i64-1,"o":"10","h":"11","l":"9","c":"10.5","v":"200"}}});
        let (slot, b) = decode(&e, &names, false).unwrap();
        assert_eq!(slot, 0);
        assert_eq!(b.ts, end);
        assert!(decode(&e, &names, true).is_none());
        for (key, val) in [
            ("x", json!(false)),
            ("T", json!(end * 1000)),
            ("s", json!("OTHER")),
            ("c", json!("12")),
            ("i", json!("5m")),
        ] {
            let mut bad = e.clone();
            bad["data"]["k"][key] = val;
            assert!(decode(&bad, &names, false).is_none());
        }
        e["data"]["k"]["t"] = json!((end - 300) * 1000);
        e["data"]["k"]["i"] = json!("5m");
        let (spot, five) = decode(&e, &names, true).unwrap();
        assert_eq!(spot, 3);
        assert_eq!(decode(&e, &names, false).unwrap().0, 1);
        let mut m = Market::default();
        m.minute.push([(end - 60) as f64, 10., 10., 10., 10.]);
        m.quoted.push([(end - 300) as f64, 10., 10., 10., 10.]);
        m.relative.push([(end - 600) as f64, 10., 10., 10., 10.]);
        assert!(!merge(&mut m, end, [Some(b), None, None, None]));
        assert!(merge(&mut m, end, [Some(b), None, Some(five), Some(five)]));
        assert_eq!(m.minute.len(), 2);
        assert_eq!(m.quoted.len(), 2);
        assert_eq!(m.relative.len(), 1);
    }
}
