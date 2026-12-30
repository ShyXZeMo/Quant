//! Public derivatives feeds used by execution. Normalize sizes to base
//! currency here so the broker never receives exchange-specific contracts.
use super::{Feed, Venue, number, trades::Print};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// Missing coverage is distinct from a conflicting, invalid or reordered
/// print. Only publication gaps can be retried on the same endpoints.
#[derive(Debug)]
pub(crate) struct MissingPrint(&'static str);
impl std::fmt::Display for MissingPrint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for MissingPrint {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mark {
    pub ms: i64,
    pub price: f64,
}

impl Mark {
    fn checked(ms: i64, price: f64, now: i64) -> Result<Self> {
        ensure!(
            (1e-12..=1e12).contains(&price) && (now - 15000..=now + 2000).contains(&ms),
            "标记价格过期或无效"
        );
        Ok(Self { ms, price })
    }
}

fn integer(v: &Value) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("行情缺少时间或编号")
}

pub(super) fn trade_rows(venue: Venue, value: &Value) -> Result<&[Value]> {
    let rows = match venue {
        Venue::Gate | Venue::Binance => value,
        Venue::Okx | Venue::Bitget => {
            ensure!(
                value["code"] == if venue == Venue::Bitget { "00000" } else { "0" },
                "交易所拒绝逐笔行情"
            );
            &value["data"]
        }
    }
    .as_array()
    .context("逐笔行情缺少成交")?;
    ensure!(rows.len() <= 1000, "逐笔行情记录过多");
    Ok(rows)
}

pub(super) fn trade_id(venue: Venue, row: &Value) -> Result<u64> {
    let key = match venue {
        Venue::Gate => "id",
        Venue::Binance => "a",
        _ => "tradeId",
    };
    integer(&row[key])
}

pub(super) fn trade(
    venue: Venue,
    id: &str,
    contract_size: f64,
    seq: u64,
    row: &Value,
) -> Result<Option<Print>> {
    let (ms, price, amount, multiplier) = match venue {
        Venue::Gate => {
            ensure!(row["contract"] == id, "逐笔合约不匹配");
            ensure!(
                row["is_internal"].is_null() || row["is_internal"].is_boolean(),
                "Gate 成交类型无效"
            );
            if row["is_internal"] == true {
                return Ok(None);
            }
            // REST may encode fractional seconds under create_time_ms.
            let v = number(&row["create_time_ms"])?;
            let ms = if v < 1e11 {
                (v * 1000.).round()
            } else {
                v.floor()
            };
            (
                ms as u64,
                number(&row["price"])?,
                number(&row["size"])?.abs(),
                contract_size,
            )
        }
        Venue::Okx => {
            ensure!(row["instId"] == id, "逐笔合约不匹配");
            (
                integer(&row["ts"])?,
                number(&row["px"])?,
                number(&row["sz"])?,
                contract_size,
            )
        }
        Venue::Bitget => {
            ensure!(row["symbol"] == id, "逐笔合约不匹配");
            (
                integer(&row["ts"])?,
                number(&row["price"])?,
                number(&row["size"])?,
                1.,
            )
        }
        Venue::Binance => (
            integer(&row["T"])?,
            number(&row["p"])?,
            number(&row["q"])?,
            1.,
        ),
    };
    let row = Print {
        id: seq,
        ms: i64::try_from(ms)?,
        price,
        volume: amount * multiplier,
    };
    row.validate()?;
    Ok(Some(row))
}

impl Feed {
    fn wire_symbol(&self) -> Result<String> {
        self.venue.contract(&format!("{}_USDT", self.base))
    }

    pub(crate) fn mark_socket(&self, now: i64) -> Result<(String, Option<Value>)> {
        let id = self.wire_symbol()?;
        Ok(match self.venue {
            Venue::Gate => (
                "wss://fx-ws.gateio.ws/v4/ws/usdt".into(),
                Some(
                    json!({"time":now,"channel":"futures.tickers","event":"subscribe","payload":[id]}),
                ),
            ),
            Venue::Bitget => (
                "wss://ws.bitget.com/v3/ws/public".into(),
                Some(
                    json!({"op":"subscribe","args":[{"instType":"usdt-futures","topic":"ticker","symbol":id}]}),
                ),
            ),
            Venue::Okx => (
                "wss://ws.okx.com/ws/v5/public".into(),
                Some(json!({"op":"subscribe","args":[{"channel":"mark-price","instId":id}]})),
            ),
            Venue::Binance => (
                format!(
                    "wss://fstream.binance.com/market/ws/{}@markPrice@1s",
                    id.to_ascii_lowercase()
                ),
                None,
            ),
        })
    }
    // Gate's ticker is change-driven. The independent mark_ stream also
    // publishes the current mark when rolling into a new 10-second bucket.
    pub(crate) fn gate_mark_subscription(&self, now: i64) -> Result<Value> {
        ensure!(self.venue == Venue::Gate, "仅 Gate 提供此标记价订阅");
        Ok(
            json!({"time":now, "channel":"futures.candlesticks","event":"subscribe",
            "payload":["10s",format!("mark_{}",self.wire_symbol()?)]}),
        )
    }

    /// Only the current mark published by Gate can corroborate a ticker.
    /// Do not backdate observations to the bucket start or extend a closed
    /// bucket to the time its final notification was received.
    pub(crate) fn gate_mark_confirmation(&self, bytes: &[u8], now: i64) -> Option<Mark> {
        let v: Value = serde_json::from_slice(bytes).ok()?;
        if self.venue != Venue::Gate
            || v["channel"] != "futures.candlesticks"
            || v["event"] != "update"
            || !v["error"].is_null()
            || !v["code"].is_null()
        {
            return None;
        }
        let ms = i64::try_from(integer(&v["time_ms"]).ok()?).ok()?;
        let name = format!("10s_mark_{}", self.wire_symbol().ok()?);
        let mut current = v["result"].as_array()?.iter().filter(|r| {
            r["n"] == name && r["w"] == false && r["t"].as_i64() == Some(ms / 10_000 * 10)
        });
        let price = number(&current.next()?["c"]).ok()?;
        if current.next().is_some() {
            return None;
        }
        Mark::checked(ms, price, now).ok()
    }

    pub(crate) fn mark(&self, bytes: &[u8], now: i64) -> Result<Option<Mark>> {
        let v: Value = serde_json::from_slice(bytes)?;
        ensure!(
            v["error"].is_null() && v["event"] != "error" && v["code"].is_null(),
            "交易所拒绝标记价订阅"
        );
        let symbol = self.wire_symbol()?;
        let arg = &v["arg"];
        let (stamp, price) = match self.venue {
            Venue::Gate if v["event"] == "update" && v["channel"] == "futures.tickers" => {
                let rows = v["result"].as_array().context("标记价缺少报价")?;
                let row = rows
                    .iter()
                    .find(|r| r["contract"] == symbol)
                    .context("标记价合约不匹配")?;
                (&v["time_ms"], &row["mark_price"])
            }
            Venue::Bitget
                if arg["topic"] == "ticker"
                    && (v["action"] == "snapshot" || v["action"] == "update") =>
            {
                ensure!(
                    arg["symbol"] == symbol && arg["instType"] == "usdt-futures",
                    "Bitget 标记价合约不匹配"
                );
                (&v["ts"], &v["data"][0]["markPrice"])
            }
            Venue::Okx if arg["channel"] == "mark-price" && v["event"].is_null() => {
                let row = &v["data"][0];
                ensure!(
                    arg["instId"] == symbol && row["instId"] == symbol && row["instType"] == "SWAP",
                    "OKX 标记价合约不匹配"
                );
                (&row["ts"], &row["markPx"])
            }
            Venue::Binance if v["e"] == "markPriceUpdate" => {
                ensure!(v["s"] == symbol, "Binance 标记价合约不匹配");
                (&v["E"], &v["p"])
            }
            _ => return Ok(None),
        };
        let ms = i64::try_from(integer(stamp)?)?;
        Ok(Some(Mark::checked(ms, number(price)?, now)?))
    }

    // A bounded same-contract REST overlap repairs a disconnected stream.
    // Numeric distances only size a query. They never establish data loss.
    pub(crate) fn recovery_url(
        &self,
        anchor: Print,
        through: Option<Print>,
        wide: bool,
    ) -> Result<String> {
        let id = self.wire_symbol()?;
        let span = through.map(|p| p.id.saturating_sub(anchor.id).saturating_add(1));
        let full = wide || (self.venue != Venue::Bitget && span.is_some_and(|n| n > 64));
        let limit = if !full {
            64
        } else if self.venue == Venue::Okx {
            500
        } else {
            1000
        };
        Ok(match self.venue {
            Venue::Gate => {
                // Ask for the seconds containing both edges, not a moving
                // 1000-trade tail. A busy second may still require a wide page.
                let start = anchor.ms / 1000;
                let end = through
                    .map(|p| format!("&to={}", p.ms / 1000 + 1))
                    .unwrap_or_default();
                format!(
                    "https://api.gateio.ws/api/v4/futures/usdt/trades?contract={id}&from={start}{end}&limit={limit}"
                )
            }
            Venue::Bitget => format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={id}&limit={limit}"
            ),
            Venue::Okx => {
                // A moving tail may roll past our anchor during publication
                // lag. A bounded history request can pin both sides by ID.
                if wide
                    && let Some(edge) = through
                    && let Some(after) = edge.id.checked_add(1)
                    && let Some(count @ 2..=100) = span
                {
                    format!(
                        "https://openapi.okx.com/api/v5/market/history-trades?instId={id}&after={after}&limit={count}"
                    )
                } else {
                    format!(
                        "https://openapi.okx.com/api/v5/market/trades?instId={id}&limit={limit}"
                    )
                }
            }
            Venue::Binance => format!(
                "https://fapi.binance.com/fapi/v1/aggTrades?symbol={id}&fromId={}&limit={}",
                anchor.id,
                span.unwrap_or(limit).clamp(1, 1000)
            ),
        })
    }

    // On an actual reconnect a busy Gate second may hide the overlap.
    // An offset is just a seek hint. Always verify the exact two records.
    pub(crate) fn older_gate_page(
        &self,
        bytes: &[u8],
        anchor: Print,
        end: Print,
    ) -> Result<Option<u64>> {
        if self.venue != Venue::Gate {
            return Ok(None);
        }
        let value: Value = serde_json::from_slice(bytes)?;
        let rows = trade_rows(Venue::Gate, &value)?;
        if !matches!(rows.len(), 64 | 1000)
            || trade_id(Venue::Gate, rows.last().unwrap())? <= anchor.id
        {
            return Ok(None);
        }
        let high = trade_id(Venue::Gate, &rows[0])?;
        let offset = high.saturating_sub(end.id).saturating_sub(48);
        Ok((1..=7000).contains(&offset).then_some(offset))
    }

    /// Follow a dense gap through bounded REST pages. Each new page must
    /// repeat the previous public edge verbatim. Offset / id arithmetic
    /// selects pages only and is never proof of continuity.
    pub(crate) async fn recover_pages<F: Future<Output = Result<Vec<u8>>>>(
        &self,
        anchor: Print,
        required: Print,
        mut request: impl FnMut(String) -> F,
    ) -> Result<Vec<Print>> {
        use tokio::time::{Duration, timeout};
        let symbol = self.wire_symbol()?;
        let forward = self.venue == Venue::Binance;
        let (mut edge, target) = if forward {
            (anchor, required)
        } else {
            (required, anchor)
        };
        let mut out = vec![];
        let mut offset = 0;
        for _ in 0..64 {
            let upper = edge.id.checked_add(1).context("成交编号溢出")?;
            let url = match self.venue {
                Venue::Binance => self.recovery_url(edge, Some(required), true)?,
                Venue::Gate => format!(
                    "{}&offset={offset}",
                    self.recovery_url(anchor, Some(required), true)?
                ),
                Venue::Okx => format!(
                    "https://openapi.okx.com/api/v5/market/history-trades?instId={symbol}&after={upper}&limit=100"
                ),
                Venue::Bitget => format!(
                    "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={symbol}&idLessThan={upper}&limit=1000"
                ),
            };
            let bytes = timeout(Duration::from_secs(4), request(url)).await??;
            let value: Value = serde_json::from_slice(&bytes)?;
            let rows = trade_rows(self.venue, &value)?;
            let mut seen = false;
            let mut last = None;
            let mut consumed = 0;
            for (index, row) in rows.iter().enumerate() {
                let seq = trade_id(self.venue, row)?;
                if let Some(prev) = last {
                    ensure!(
                        if forward { seq > prev } else { seq < prev },
                        "分页成交编号重复或倒序"
                    );
                }
                last = Some(seq);
                if !seen && seq != edge.id {
                    continue;
                }
                let Some(p) = trade(self.venue, &symbol, self.contract, seq, row)? else {
                    ensure!(seq != target.id && seq != edge.id, "补读端点为内部成交");
                    continue;
                };
                if !seen {
                    ensure!(p == edge, "分页补读重叠记录发生变化");
                    seen = true;
                    continue;
                }
                ensure!(
                    if forward {
                        p.ms >= edge.ms
                    } else {
                        p.ms <= edge.ms
                    },
                    "分页补读时间倒退"
                );
                if seq == target.id {
                    ensure!(p == target, "补读与实时成交不一致");
                    if forward {
                        out.push(p);
                    } else {
                        out.reverse();
                        out.push(required);
                    }
                    return Ok(out);
                }
                ensure!(
                    if forward {
                        seq < target.id
                    } else {
                        seq > target.id
                    },
                    "分页补读成交缺失"
                );
                out.push(p);
                edge = p;
                consumed = index;
            }
            if !seen
                && self.venue == Venue::Gate
                && out.is_empty()
                && rows.len() == 1000
                && last.is_some_and(|id| id > required.id)
            {
                // The request is bounded to full seconds. A very active
                // second can have more than one page AFTER the right edge.
                // Discard these newer trades and seek the exact edge.
                offset += rows.len() - 1;
                continue;
            }
            if !seen || consumed == 0 {
                return Err(MissingPrint("成交分页未覆盖重叠端点").into());
            }
            offset += consumed;
        }
        anyhow::bail!("逐笔中断超出可核实的分页范围")
    }

    pub(crate) fn recover(
        &self,
        bytes: &[u8],
        anchor: Print,
        required: Option<Print>,
    ) -> Result<Vec<Print>> {
        let value: Value = serde_json::from_slice(bytes)?;
        let id = self.wire_symbol()?;
        let rows = trade_rows(self.venue, &value)?;
        let mut last = None;
        let mut out = Vec::new();
        let mut matched = required.is_none();
        for n in 0..rows.len() {
            let row = &rows[if self.venue == Venue::Binance {
                n
            } else {
                rows.len() - 1 - n
            }];
            let seq = trade_id(self.venue, row)?;
            if last.is_none() && seq != anchor.id {
                continue;
            }
            if let Some(prev) = last {
                ensure!(seq > prev, "补读成交编号重复或倒序");
            }
            last = Some(seq);
            let Some(row) = trade(self.venue, &id, self.contract, seq, row)? else {
                ensure!(seq != anchor.id, "补读锚点为内部成交");
                continue;
            };
            if seq == anchor.id {
                ensure!(row == anchor, "补读重叠记录发生变化");
            } else {
                ensure!(
                    row.ms >= out.last().unwrap_or(&anchor).ms,
                    "补读成交时间倒退"
                );
                if let Some(p) = required.filter(|x| x.id == seq) {
                    ensure!(row == p, "补读与实时成交不一致");
                    matched = true;
                }
                out.push(row);
                // A mandatory repair ends at the exact socket print. REST can
                // already contain records newer than the buffered stream.
                if required.is_some() && matched {
                    break;
                }
            }
        }
        if last.is_none() {
            return Err(MissingPrint("公开成交未覆盖最后一次逐笔记录").into());
        }
        if !matched {
            return Err(MissingPrint("最新成交仍未发布，无法核实中间成交").into());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Instrument;
    fn feed(venue: &str) -> Feed {
        Feed::new(
            &Instrument {
                exchange: venue.into(),
                symbol: "ETH_USDT".into(),
                lot_size: 0.1,
                tick_size: 0.01,
                contract_size: 0.01,
            },
            60,
        )
        .unwrap()
    }
    const MS: i64 = 1750000000123;
    #[test]
    fn marks_reject_wrong_symbol_clock_and_missing_price() -> Result<()> {
        for (venue, data) in [
            (
                "gate",
                json!({"channel":"futures.tickers","event":"update","time_ms":MS,"result":[{"contract":"ETH_USDT","mark_price":"1510"}]}),
            ),
            (
                "binance",
                json!({"e":"markPriceUpdate","s":"ETHUSDT","E":MS,"p":"1510"}),
            ),
            (
                "okx",
                json!({"arg":{"channel":"mark-price","instId":"ETH-USDT-SWAP"},"data":[{"instId":"ETH-USDT-SWAP","instType":"SWAP","markPx":"1510","ts":MS.to_string()}]}),
            ),
            (
                "bitget",
                json!({"arg":{"topic":"ticker","symbol":"ETHUSDT","instType":"usdt-futures"},"action":"snapshot","data":[{"markPrice":"1510"}],"ts":MS}),
            ),
        ] {
            let f = feed(venue);
            let raw = data.to_string();
            assert_eq!(
                f.mark(raw.as_bytes(), MS)?,
                Some(Mark {
                    ms: MS,
                    price: 1510.
                })
            );
            assert!(f.mark(raw.replace("ETH", "BTC").as_bytes(), MS).is_err());
            assert!(f.mark(raw.replace("1510", "NaN").as_bytes(), MS).is_err());
            assert!(f.mark(raw.as_bytes(), MS + 16000).is_err());
            assert!(f.mark(raw.as_bytes(), MS - 2100).is_err());
        }
        Ok(())
    }
    #[test]
    fn only_the_current_open_gate_mark_bucket_can_confirm_a_quote() -> Result<()> {
        let f = feed("gate");
        let request = f.gate_mark_subscription(MS / 1000)?;
        assert_eq!(request["payload"], json!(["10s", "mark_ETH_USDT"]));
        assert_eq!(request["channel"], "futures.candlesticks");
        let data = json!({"channel":"futures.candlesticks","event":"update","time_ms":MS,
            "result":[{"n":"10s_mark_ETH_USDT","t":MS/10000*10,"w":false,"c":"1510.50"}]});
        let read = |data: &Value, now| f.gate_mark_confirmation(data.to_string().as_bytes(), now);
        assert_eq!(
            read(&data, MS + 60),
            Some(Mark {
                ms: MS,
                price: 1510.5
            })
        );
        assert!(read(&data, MS + 15001).is_none());
        assert!(read(&data, MS - 2001).is_none());
        for (field, bad) in [
            ("n", json!("10s_ETH_USDT")),
            ("n", json!("10s_mark_BTC_USDT")),
            ("n", json!("1m_mark_ETH_USDT")),
            ("n", json!("10s_index_ETH_USDT")),
            ("t", json!(MS / 10000 * 10 - 10)),
            ("t", json!(MS / 10000 * 10 + 10)),
            ("w", json!(true)),
            ("w", Value::Null),
            ("c", json!("NaN")),
            ("c", json!("0")),
        ] {
            let mut msg = data.clone();
            msg["result"][0][field] = bad;
            assert!(read(&msg, MS).is_none());
        }
        let mut msg = data.clone();
        msg["result"]
            .as_array_mut()
            .unwrap()
            .push(data["result"][0].clone());
        assert!(read(&msg, MS).is_none());
        msg["result"][1]["w"] = json!(true);
        assert_eq!(read(&msg, MS), read(&data, MS));
        assert!(
            feed("okx")
                .gate_mark_confirmation(data.to_string().as_bytes(), MS)
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn dense_recovery_checks_each_public_page_edge_and_excludes_future_records() -> Result<()>
    {
        for venue in ["binance", "okx", "bitget", "gate"] {
            let f = feed(venue);
            let p = |id| Print {
                id,
                ms: MS,
                price: 1500.,
                volume: if matches!(venue, "okx" | "gate") {
                    0.02
                } else {
                    2.
                },
            };
            let encode = |ids: &[u64]| {
                let rows=ids.iter().map(|id|match venue{
                    "gate"=>json!({"id":id,"price":"1500","contract":"ETH_USDT","create_time_ms":MS,"size":"2"}),
                    "bitget"=>json!({"price":"1500","symbol":"ETHUSDT","ts":MS,"tradeId":id,"size":"2"}),
                    "okx"=>json!({"px":"1500","instId":"ETH-USDT-SWAP","ts":MS,"tradeId":id,"sz":"2"}),
                    _=>json!({"p":"1500","T":MS,"a":id,"q":"2"})
                }).collect::<Vec<_>>();
                match venue {
                    "bitget" => json!({"code":"00000","data":rows}),
                    "okx" => json!({"code":"0","data":rows}),
                    _ => json!(rows),
                }
            };
            let (first, second) = if venue == "binance" {
                (encode(&[10, 13, 15]), encode(&[15, 22, 26, 30]))
            } else {
                (encode(&[30, 26, 22, 15]), encode(&[15, 13, 10, 8]))
            };
            let mut calls = vec![];
            let pages = [first.clone(), second.clone()];
            let rows = f
                .recover_pages(p(10), p(26), |url| {
                    let data = pages[calls.len()].to_string().into_bytes();
                    calls.push(url);
                    std::future::ready(Ok(data))
                })
                .await?;
            assert_eq!(rows, [p(13), p(15), p(22), p(26)]);
            let key = match venue {
                "gate" => "offset=3",
                "okx" => "after=16",
                "bitget" => "idLessThan=16",
                _ => "fromId=15",
            };
            assert!(calls[1].contains(key));
            let mut changed = second;
            let row = if matches!(venue, "okx" | "bitget") {
                &mut changed["data"][0]
            } else {
                &mut changed[0]
            };
            row[match venue {
                "okx" => "px",
                "binance" => "p",
                _ => "price",
            }] = json!("1501");
            let mut iter = [first, changed].into_iter();
            let err = f
                .recover_pages(p(10), p(26), |_| {
                    std::future::ready(Ok(iter.next().unwrap().to_string().into_bytes()))
                })
                .await
                .unwrap_err();
            assert!(err.to_string().contains("重叠记录发生变化") && !err.is::<MissingPrint>());
        }
        Ok(())
    }
    #[test]
    fn reconnect_verifies_timestamps_and_units_even_with_sparse_transaction_ids() -> Result<()> {
        for venue in ["okx", "binance", "bitget"] {
            let f = feed(venue);
            let p = |id| Print {
                id,
                ms: MS,
                price: 1500.,
                volume: if venue == "okx" { 0.02 } else { 2. },
            };
            let encode = |ids: &[u64]| {
                let payload: Value = match venue {
                    "okx" => {
                        json!({"code":"0","data":ids.iter().rev().map(|id|json!({"px":"1500","instId":"ETH-USDT-SWAP","ts":MS,"tradeId":id,"sz":"2"})).collect::<Vec<_>>()})
                    }
                    "bitget" => {
                        json!({"code":"00000","data":ids.iter().rev().map(|id|json!({"price":"1500","symbol":"ETHUSDT","ts":MS,"tradeId":id,"size":"2"})).collect::<Vec<_>>()})
                    }
                    _ => json!(
                        ids.iter()
                            .map(|id| json!({"p":"1500","T":MS,"a":id,"q":"2"}))
                            .collect::<Vec<_>>()
                    ),
                };
                payload.to_string()
            };
            let bytes = encode(&[10, 11, 12]);
            if venue == "okx" {
                assert!(
                    f.recovery_url(p(10), Some(p(12)), true)?
                        .ends_with("/history-trades?instId=ETH-USDT-SWAP&after=13&limit=3")
                );
                assert!(
                    f.recovery_url(p(10), Some(p(110)), true)?
                        .ends_with("/trades?instId=ETH-USDT-SWAP&limit=500")
                );
                assert_eq!(f.recover(bytes.as_bytes(), p(10), Some(p(11)))?, [p(11)]);
            }
            assert_eq!(
                f.recover(bytes.as_bytes(), p(10), Some(p(12)))?,
                [p(11), p(12)]
            );
            assert!(f.recover(bytes.as_bytes(), p(9), None).is_err());
            assert!(f.recover(bytes.as_bytes(), p(10), Some(p(13))).is_err());
            assert!(
                f.recover(
                    bytes.as_bytes(),
                    p(10),
                    Some(Print {
                        ms: MS + 1,
                        ..p(12)
                    })
                )
                .is_err()
            );
            assert_eq!(
                f.recover(encode(&[10, 13]).as_bytes(), p(10), Some(p(13)))?,
                [p(13)]
            );
        }
        Ok(())
    }
}
