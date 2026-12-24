//! Public headlines are opt-in. URLs are fixed and source links checked
//! before storage. Headlines do not retroactively supply trading inputs.
use crate::{domain::fingerprint, market::collector, storage::Store, strategy::events::RELEASES};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const GATE: &str = "Gate";
const DESK: &str = "CoinDesk";
const FED: &str = "Federal Reserve";
const SOURCES: [&str; 3] = [GATE, DESK, FED];
static REFRESH: Mutex<()> = Mutex::const_new(());
#[derive(sqlx::FromRow)]
struct Headline {
    source: String,
    title: String,
    url: String,
    published: i64,
    seen: i64,
}

fn classify(source: &str, title: &str) -> (&'static str, &'static str) {
    let s = title.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| s.contains(w));
    if source == FED {
        return if any(&["fomc statement", "monetary policy decision"]) {
            ("risk", "货币政策声明")
        } else {
            ("neutral", "宏观公告")
        };
    }
    if !any(&[
        "ethereum",
        "ether",
        "btc",
        "eth ",
        "bitcoin",
        "crypto",
        "以太坊",
        "比特币",
        "加密货币",
        "永续合约",
        "合约维护",
        "futures maintenance",
    ]) || any(&[
        "?", "？", "could ", "might ", "may ", "rumor", " not ", " no ", "传闻", "有望", "预计",
        "或将", "否认", "恢复", "完成", "resolved",
    ]) {
        return ("neutral", "未匹配明确方向");
    }
    let up = any(&[
        "net inflow",
        "record inflow",
        "etf approved",
        "净流入",
        "批准现货",
    ]);
    let down = any(&[
        "net outflow",
        "record outflow",
        "etf rejected",
        "净流出",
        "拒绝现货",
    ]);
    if any(&[
        "暂停交易",
        "漏洞",
        "安全事件",
        "紧急",
        "维护",
        "系统升级",
        "outage",
        "security incident",
        "halt trading",
        "emergency",
        "hacked",
    ]) || up && down
    {
        ("risk", "交易风险或方向冲突关键词")
    } else if up {
        ("bullish", "净流入或获批关键词")
    } else if down {
        ("bearish", "净流出或被拒关键词")
    } else {
        ("neutral", "未匹配方向关键词")
    }
}
fn rss(feed: &str, raw: &[u8]) -> Result<Vec<Headline>> {
    let host = if feed == FED {
        "federalreserve.gov"
    } else {
        "coindesk.com"
    };
    let doc = roxmltree::Document::parse_with_options(
        std::str::from_utf8(raw)?,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 50000,
            ..Default::default()
        },
    )?;
    Ok(doc
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .filter_map(|row| {
            let text = |tag: &str| {
                row.children()
                    .find(|n| n.has_tag_name(tag))?
                    .text()
                    .map(str::trim)
            };
            let url = reqwest::Url::parse(text("link")?).ok()?;
            if url.scheme() != "https"
                || url.host_str()?.trim_start_matches("www.") != host
                || url.port().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            let date = DateTime::parse_from_rfc2822(text("pubDate")?).ok()?;
            Some(Headline {
                source: feed.into(),
                title: text("title")?.into(),
                url: url.to_string(),
                published: date.timestamp(),
                seen: 0,
            })
        })
        .take(100)
        .collect())
}
fn gate(raw: &[u8]) -> Result<Vec<Headline>> {
    let data: Value = serde_json::from_slice(raw)?;
    ensure!(data["code"] == 0, "公告未返回");
    Ok(data["data"]["list"]
        .as_array()
        .context("缺少公告列表")?
        .iter()
        .filter_map(|row| {
            let key = row["url"]
                .as_str()
                .and_then(|s| s.strip_prefix("/announcements/article/"))
                .and_then(|id| id.parse::<u64>().ok())
                .or_else(|| row["id"].as_u64())?;
            let published = ["release_timestamp", "release_time", "created_t"]
                .iter()
                .find_map(|&k| {
                    row[k]
                        .as_i64()
                        .or_else(|| row[k].as_str()?.parse().ok())
                        .filter(|s| *s > 0)
                })?;
            Some(Headline {
                source: GATE.into(),
                title: row["title"].as_str()?.trim().into(),
                url: format!("https://www.gate.com/zh/announcements/article/{key}"),
                published,
                seen: 0,
            })
        })
        .take(100)
        .collect())
}

async fn collect(source: &str) -> Result<Vec<Headline>> {
    let client = collector::client()?;
    let request = match source {
        FED => client.get("https://www.federalreserve.gov/feeds/press_monetary.xml"),
        DESK => client.get("https://www.coindesk.com/arc/outboundfeeds/rss/"),
        GATE => client
            .post("https://api.gateio.ws/api/v4/ann/list_article")
            .header("Content-Type", "application/json")
            .body(r#"{"page":"1","size":"45","lang":"cn","pinned":0,"timer":"14"}"#),
        _ => anyhow::bail!("未知公告源"),
    };
    let mut response = request.send().await?.error_for_status()?;
    let mut raw = vec![];
    while let Some(chunk) = response.chunk().await? {
        ensure!(raw.len() + chunk.len() <= 2_000_000, "公告响应过大");
        raw.extend_from_slice(&chunk);
    }
    let mut rows = if source == GATE {
        gate(&raw)?
    } else {
        rss(source, &raw)?
    };
    let ts = chrono::Utc::now().timestamp();
    rows.retain(|r| {
        r.published > 0
            && r.published <= ts
            && (1..=400).contains(&r.title.chars().count())
            && r.url.len() <= 2048
    });
    ensure!(!rows.is_empty(), "未返回可核验的公告");
    for row in &mut rows {
        row.seen = ts;
    }
    Ok(rows)
}
pub async fn refresh(db: &Store) -> Result<()> {
    let _permit = REFRESH.lock().await;
    let last: Option<i64> = sqlx::query_scalar("SELECT MAX(attempted) FROM feed_status")
        .fetch_one(&db.market)
        .await?;
    if last.is_some_and(|ts| (0..120).contains(&(chrono::Utc::now().timestamp() - ts))) {
        return Ok(());
    }
    let (g, d, f) = tokio::join!(collect(GATE), collect(DESK), collect(FED));
    let _guard = db.write_guard()?;
    let mut tx = db.market.begin_with("BEGIN IMMEDIATE").await?;
    for (source, items) in SOURCES.iter().zip([g, d, f]) {
        let now = chrono::Utc::now().timestamp();
        sqlx::query("INSERT INTO feed_status(source,attempted,success) VALUES(?,?,?) ON CONFLICT(source) DO UPDATE SET attempted=excluded.attempted,success=COALESCE(excluded.success,success)")
        .bind(source).bind(now).bind(items.is_ok().then_some(now)).execute(&mut *tx).await?;
        for item in items.unwrap_or_default() {
            let id = fingerprint(&(source, item.published, &item.url, &item.title))?;
            sqlx::query("INSERT OR IGNORE INTO headlines(id,source,published,seen,title,url) VALUES(?,?,?,?,?,?)")
                .bind(id).bind(source).bind(item.published).bind(item.seen).bind(item.title).bind(item.url)
                .execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn feed(db: &Store, now: i64, full: bool) -> Result<Value> {
    let status: Vec<(String, i64, Option<i64>)> =
        sqlx::query_as("SELECT source,attempted,success FROM feed_status ORDER BY source")
            .fetch_all(&db.market)
            .await?;
    let missing: Vec<_> = status
        .iter()
        .filter(|(_, t, s)| s != &Some(*t) || now - *t > 900)
        .map(|s| &s.0)
        .collect();
    let rows: Vec<Headline> = sqlx::query_as(
        "SELECT * FROM headlines WHERE seen<=? ORDER BY published DESC,seen DESC,id LIMIT ?",
    )
    .bind(now)
    .bind(if full { 250 } else { 3 })
    .fetch_all(&db.market)
    .await?;
    let mut items = Vec::new();
    for row in rows {
        let (bias, reason) = classify(&row.source, &row.title);
        items.push(
            json!({"title":row.title,"published_at":row.published,"seen":row.seen,"url":row.url,
            "source":row.source,"reason":reason,"bias":bias}),
        );
    }
    for e in collector::events(db, now - 7 * 86400, now)
        .await?
        .into_iter()
        .rev()
        .take(if full { 250 } else { 3 })
    {
        items.push(json!({"source":e.source,"title":e.title,"published_at":e.occurred_at,"seen":e.visible_at,
            "reason":format!("导入评分 {}",e.score),"bias":if e.score>0.{"bullish"}else if e.score<0.{"bearish"}else{"neutral"}}));
    }
    for e in RELEASES
        .iter()
        .rev()
        .filter(|r| r.published <= now)
        .take(if full { usize::MAX } else { 3 })
    {
        items.push(
            json!({"title":e.title,"published_at":e.published,"source":e.source,"url":e.url,
            "historical":true,"bias":"neutral","reason":"内置历史首发值，接收延迟由策略设置"}),
        );
    }
    items.sort_by_key(|v| std::cmp::Reverse(v["published_at"].as_i64()));
    if !full {
        items.truncate(3);
    }
    Ok(
        json!({"items":items,"updated_at":status.iter().map(|s|s.1).max(),"missing":missing,
        "status":if status.is_empty(){"history"}else if missing.is_empty(){"ok"}else{"partial"}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feeds_reject_external_links_and_keep_the_title_as_text() {
        let xml=br#"<rss><channel><item><title><![CDATA[Bitcoin ETF approved]]></title><link>https://www.coindesk.com/story</link><pubDate>Tue, 22 Dec 2026 12:00:00 GMT</pubDate></item><item><title>Other</title><link>https://coindesk.com.example.org/</link><pubDate>Tue, 22 Dec 2026 12:00:00 GMT</pubDate></item></channel></rss>"#;
        let rows = rss(DESK, xml).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(classify(DESK, &rows[0].title).0, "bullish");
        assert!(rss(FED, br#"<!DOCTYPE doc [<!ENTITY x 'abc'>]><doc/>"#).is_err());
        assert_eq!(classify(GATE, "ETH 永续合约维护完成").0, "neutral");
    }
}
