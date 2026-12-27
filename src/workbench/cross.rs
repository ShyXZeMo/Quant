//! Freeze the second perpetual and synchronized hourly spot closes alongside
//! the trading tape. Live execution always uses the native venue. A research
//! tape can explicitly record a fallback source for missing candles.
use super::{
    replay::check_range,
    tape::{self, Source},
};
use crate::{domain::Instrument, market::CrossClose, strategy::Strategy};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::BTreeMap;

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|p| (1e-12..=1e12).contains(p))
}

fn decode(venue: &str, data: &[u8], start: i64, end: i64) -> Result<BTreeMap<i64, f64>> {
    let v: Value = serde_json::from_slice(data).context("无法读取现货收盘价")?;
    let rows = match venue {
        "okx" if v["code"] == "0" => &v["data"],
        "bitget" if v["code"] == "00000" => &v["data"],
        "gate" | "binance" => &v,
        _ => bail!("交易所没有提供可用现货行情"),
    };
    let mut out = BTreeMap::new();
    for row in rows.as_array().context("缺少现货 K 线")? {
        let raw = row[0]
            .as_i64()
            .or_else(|| row[0].as_str()?.parse().ok())
            .context("现货日期无效")?;
        let ts = if venue == "gate" { raw } else { raw / 1000 };
        if ts < start || ts >= end {
            continue;
        }
        ensure!(ts % 3600 == 0, "现货小时行情时间错位");
        if (venue == "okx" && row[8] == "0")
            || (venue == "gate" && (row[7] == "false" || row[7] == false))
        {
            return Err(super::quotes::Unpublished(format!(
                "{venue} 现货小时线（{}）",
                super::replay::readable(ts + 3600)
            ))
            .into());
        }
        ensure!(
            (venue != "okx" || row[8] == "1")
                && (venue != "gate" || row[7] == "true" || row[7] == true),
            "现货小时行情缺少收盘状态"
        );
        let close = number(&row[if venue == "gate" { 2 } else { 4 }]).context("现货价格无效")?;
        ensure!(out.insert(ts + 3600, close).is_none(), "现货行情时间重复");
    }
    if out.len() as i64 != (end - start) / 3600 {
        return Err(super::quotes::Unpublished(format!(
            "{venue} 现货小时线（{}）",
            super::replay::readable(end)
        ))
        .into());
    }
    Ok(out)
}

pub(super) async fn spot(
    inst: &Instrument,
    mut start: i64,
    end: i64,
) -> Result<BTreeMap<i64, f64>> {
    let base = inst
        .symbol
        .strip_suffix("_USDT")
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .context("现货交易对无效")?;
    let mut prices = BTreeMap::new();
    while start < end {
        let to = (start + 96 * 3600).min(end);
        let lo = start * 1000;
        let hi = to * 1000;
        let url = match inst.exchange.as_str() {
            "gate" => format!(
                "https://api.gateio.ws/api/v4/spot/candlesticks?currency_pair={base}_USDT&interval=1h&from={start}&to={}",
                to - 1
            ),
            "binance" => format!(
                "https://api.binance.com/api/v3/klines?symbol={base}USDT&interval=1h&startTime={lo}&endTime={}",
                hi - 1
            ),
            "okx" => format!(
                "https://openapi.okx.com/api/v5/market/history-candles?instId={base}-USDT&bar=1H&after={hi}&limit=100"
            ),
            "bitget" => format!(
                "https://api.bitget.com/api/v3/market/history-candles?category=SPOT&symbol={base}USDT&interval=1H&startTime={}&endTime={hi}&limit=100",
                lo - 1
            ),
            _ => bail!("未接入该平台现货行情"),
        };
        let body = super::quotes::window(url, to).await?;
        prices.extend(
            decode(&inst.exchange, &body, start, to)
                .with_context(|| format!("{} 现货基差数据不足", inst.symbol))?,
        );
        start = to;
    }
    Ok(prices)
}

/// A missing spot hour can use the close of the last complete five-minute
/// candle of that hour. Fill only missing spot inputs, never perpetuals.
pub(super) async fn research_spot(
    cache: &super::history::cache::Cache,
    inst: &Instrument,
    mut start: i64,
    end: i64,
    changes: &mut Vec<crate::market::archive::Replacement>,
) -> Result<BTreeMap<i64, f64>> {
    use super::quotes;
    let mut rows = BTreeMap::new();
    let since = (chrono::Utc::now().timestamp() / 3600 - 9900) * 3600;
    while start < end {
        let stop = (start + 96 * 3600).min(end);
        if inst.exchange != "gate" || start >= since {
            match cache
                .spot(inst, start, stop, |lo, hi| spot(inst, lo, hi))
                .await
            {
                Ok(native) => {
                    rows.extend(native);
                    start = stop;
                    continue;
                }
                Err(e)
                    if quotes::temporary(&e)
                        || quotes::missing(&e)
                        || e.is::<quotes::Unpublished>() => {}
                Err(e) => return Err(e),
            }
        }
        let data = cache.spot_bars(inst, start, stop, changes).await?;
        rows.extend(
            data.into_iter()
                .filter(|b| b.ts % 3600 == 0)
                .map(|b| (b.ts, b.close)),
        );
        start = stop;
    }
    Ok(rows)
}

fn synthetic(inst: &Instrument, start: i64, end: i64) -> BTreeMap<i64, f64> {
    let offset = if inst.symbol == "BTC_USDT" { 0.7 } else { 2.1 };
    tape::sample(&inst.symbol, start, end, 3600)
        .map(|b| {
            let spread = 0.001 * (b.ts as f64 / 36000. + offset).sin();
            (b.ts, b.close / (1. + spread))
        })
        .collect()
}

pub(crate) async fn collect(
    source: &Source,
    inst: &Instrument,
    strategy: &Strategy,
    from: i64,
    until: i64,
) -> Result<Vec<CrossClose>> {
    collect_research(source, inst, strategy, from, until, None).await
}

pub(crate) async fn collect_research(
    source: &Source,
    inst: &Instrument,
    strategy: &Strategy,
    from: i64,
    until: i64,
    mut research: Option<(
        &super::history::cache::Cache,
        &mut Vec<crate::market::archive::Replacement>,
    )>,
) -> Result<Vec<CrossClose>> {
    let Some((symbol, basis)) = strategy.cross_market() else {
        return Ok(vec![]);
    };
    ensure!(
        !matches!(source, Source::File { .. }),
        "单合约归档缺少同步联动行情。请选择公开或示例行情，或改用原始方向、直接入场及固定分配。"
    );
    let start = from / 300 * 300;
    let end = until / 300 * 300;
    if start >= end {
        return Ok(vec![]);
    }
    let peer = source.instrument(&inst.exchange, symbol).await?;
    let hour = start / 3600 * 3600;
    let stop = end / 3600 * 3600;
    let cache = research.as_ref().map(|(cache, _)| *cache);
    let prices = async |symbol: &Instrument, changes: &mut Vec<_>| -> Result<BTreeMap<i64, f64>> {
        if !basis || hour == stop {
            return Ok(BTreeMap::new());
        }
        if matches!(source, Source::Sample) {
            Ok(synthetic(symbol, hour, stop))
        } else if let Some(cache) = cache {
            research_spot(cache, symbol, hour, stop, changes).await
        } else {
            spot(symbol, hour, stop).await
        }
    };
    let futures = async {
        let mut cursor = start;
        let mut rows = Vec::new();
        while cursor < end {
            let next = (cursor + 30 * 86400).min(end);
            let bars = match (source, research.as_mut()) {
                (Source::Public, Some((cache, changes))) => {
                    cache.bars(&peer, 300, cursor, next, changes).await?.0
                }
                (Source::Public, None) if cursor + 300 == next => vec![
                    super::quotes::closed(&peer, 300, cursor)
                        .await
                        .with_context(|| {
                            format!("等待 {} {} 参照永续收盘", peer.exchange, peer.symbol)
                        })?,
                ],
                _ => source.bars(&peer, 300, 300, cursor, next).await?,
            };
            let mut bars = bars;
            if matches!(source, Source::Public)
                && research.is_none()
                && bars.last().map_or(cursor, |b| b.ts) == next - 300
            {
                check_range(&bars, 300, cursor, next - 300)?;
                bars.push(super::quotes::closed(&peer, 300, next - 300).await?);
            }
            check_range(&bars, 300, cursor, next)
                .with_context(|| format!("{} {} 参照永续行情缺失", peer.exchange, peer.symbol))?;
            rows.extend(bars.into_iter().map(|b| CrossClose {
                ts: b.ts,
                reference: b.close,
                spot: None,
            }));
            cursor = next;
        }
        Ok::<_, anyhow::Error>(rows)
    };
    let (mut main_spot, mut peer_spot) = (vec![], vec![]);
    let (mut rows, left, right) = tokio::try_join!(
        futures,
        prices(inst, &mut main_spot),
        prices(&peer, &mut peer_spot)
    )?;
    if let Some((_, changes)) = research {
        changes.extend(main_spot);
        changes.extend(peer_spot);
    }
    if basis {
        for row in &mut rows {
            let ts = row.ts;
            if ts % 3600 == 0 {
                row.spot = Some([
                    *left.get(&ts).context("缺少交易合约的现货价")?,
                    *right.get(&ts).context("缺少参照合约的现货价")?,
                ]);
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::decode;
    #[test]
    fn spot_closes_are_aligned_by_close_time_and_never_filled_in() {
        let cases = [
            ("gate", r#"[["3600","99","42","1","2","3","4","true"]]"#),
            (
                "okx",
                r#"{"code":"0","data":[["3600000","1","2","3","42","1","1","1","1"]]}"#,
            ),
            (
                "bitget",
                r#"{"code":"00000","data":[["3600000","1","2","3","42"]]}"#,
            ),
            ("binance", r#"[[3600000,"1","2","3","42"]]"#),
        ];
        for (venue, body) in cases {
            let prices = decode(venue, body.as_bytes(), 3600, 7200).unwrap();
            assert_eq!(prices[&7200], 42.);
            assert!(decode(venue, body.as_bytes(), 3600, 10800).is_err());
        }
        let open = br#"[["3600","99","42","1","2","3","4","false"]]"#;
        assert!(decode("gate", open, 3600, 7200).is_err());
    }
}
