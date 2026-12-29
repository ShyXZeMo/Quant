//! The chart's forming candles are not a trading feed. This receiver only
//! commits a final Binance USD-M message after the UTC close has passed.
use super::{Bar, Duration, Provider, Result, Store, Utc, health, time};
use crate::{exchange::venue::Venue, workbench::quotes::number};
use anyhow::{Context, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use sqlx::types::Json;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub(super) fn decode(body: &[u8], contract: &str, now: i64) -> Result<(Bar, bool, i64)> {
    let value: Value = serde_json::from_slice(body).context("订阅消息无效")?;
    let k = &value["k"];
    ensure!(
        value["e"] == "kline" && value["s"] == contract && k["s"] == contract && k["i"] == "1m",
        "订阅的交易对或周期不符"
    );
    let event = value["E"].as_i64().context("订阅缺少事件时间")?;
    let final_bar = k["x"].as_bool().context("订阅缺少收盘标识")?;
    let t = k["t"].as_i64().context("缺少开盘时间")?;
    ensure!(
        t > 0
            && t % 60000 == 0
            && (now - 120_000..=now + 3000).contains(&t)
            && k["T"] == t + 59999
            && (now - 20000..=now + 3000).contains(&event)
            && event >= t
            && (!final_bar || event >= t + 59999),
        "推送时间或收盘边界异常"
    );
    let field = |s: &str| number(&k[s]).context("推送行情数值无效");
    let bar = Bar {
        ts: t / 1000 + 60,
        open: field("o")?,
        high: field("h")?,
        low: field("l")?,
        close: field("c")?,
        volume: field("v")?,
        ..Default::default()
    };
    bar.validate(60)?;
    Ok((bar, final_bar, event))
}

async fn receive(db: Option<&Store>, p: &Provider, symbol: &str) -> Result<(Bar, bool, i64)> {
    let contract = Venue::Binance.contract(symbol)?;
    super::super::public::validate(p)?;
    let url = format!("{}/{}@kline_1m", p.url, contract.to_lowercase());
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(64 * 1024))
        .max_frame_size(Some(64 * 1024));
    let (mut ws, _) = time::timeout(
        Duration::from_secs(7),
        connect_async_with_config(url, Some(cfg), true),
    )
    .await
    .context("币安订阅连接超时")?
    .map_err(|_| anyhow::anyhow!("币安订阅连接失败"))?;
    loop {
        let frame = time::timeout(Duration::from_secs(30), ws.next())
            .await
            .context("推送超时")?
            .context("订阅已结束")?
            .context("订阅中断")?;
        match frame {
            Message::Text(text) => {
                let now = Utc::now().timestamp_millis();
                let (bar, closed, event) = decode(text.as_bytes(), &contract, now)?;
                let Some(db) = db else {
                    return Ok((bar, closed, event));
                };
                if !closed {
                    continue;
                }
                let until = bar.ts * 1000;
                ensure!(until <= now + 3001, "收盘晚于本地时间");
                if until > now {
                    time::sleep(Duration::from_millis((until - now) as u64)).await;
                }
                ensure!(until <= Utc::now().timestamp_millis(), "服务器时钟发生变化");
                sqlx::query("INSERT OR IGNORE INTO feed_observations(provider,symbol,step,ts,observed_ms,received_ms,payload)
                    VALUES(?,?,60,?,?,?,?)")
                    .bind(p.id()?).bind(symbol).bind(bar.ts).bind(event).bind(now).bind(Json(bar))
                    .execute(&db.market).await.context("保存收盘推送失败")?;
                health(db, p, true, &format!("{symbol} 收盘已确认")).await;
            }
            Message::Ping(_) => ws.flush().await.context("推送心跳失败")?,
            Message::Close(_) => bail!("订阅已关闭"),
            _ => {}
        }
    }
}

pub(in crate::workbench::feeds) async fn probe(
    p: &Provider,
    symbol: &str,
) -> Result<(Bar, bool, i64)> {
    time::timeout(Duration::from_secs(12), receive(None, p, symbol))
        .await
        .context("未收到币安行情推送")?
}

pub(super) async fn listen(db: Store, p: Provider, symbol: String) {
    let mut delay = 5;
    loop {
        let start = time::Instant::now();
        if let Err(e) = receive(Some(&db), &p, &symbol).await {
            health(&db, &p, false, &format!("{symbol} · {e}")).await;
        }
        if start.elapsed().as_secs() >= 60 {
            delay = 5
        }
        time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(180);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_final_venue_messages_are_eligible() -> Result<()> {
        let start = 1_800_000_000_000i64;
        let mut row = json!({"s":"ETHUSDT","e":"kline","E":start+60200,
            "k":{"s":"ETHUSDT","t":start,"T":start+59999,"i":"1m","x":false,
            "o":"10","c":"11","l":"9","h":"12","v":"4"}});
        let parse = |r: &Value| decode(r.to_string().as_bytes(), "ETHUSDT", start + 60000);
        assert!(!parse(&row)?.1);
        row["k"]["x"] = json!(true);
        let (bar, closed, _) = parse(&row)?;
        assert!(closed);
        assert_eq!(bar.ts, start / 1000 + 60);
        assert!(decode(row.to_string().as_bytes(), "BTCUSDT", start + 60000).is_err());
        row["E"] = json!(start + 50000);
        assert!(parse(&row).is_err());
        Ok(())
    }
}
