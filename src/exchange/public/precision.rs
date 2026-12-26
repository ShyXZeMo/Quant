//! Public derivatives feeds used by execution. Normalize sizes to base
//! currency here so the broker never receives exchange-specific contracts.
use super::{Feed, Venue, number, trades::Print};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mark {
    pub ms: i64,
    pub price: f64,
}

fn integer(v: &Value) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("行情缺少时间或编号")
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
        let price = number(price)?;
        ensure!(
            (1e-12..=1e12).contains(&price) && (now - 15000..=now + 2000).contains(&ms),
            "标记价格过期或无效"
        );
        Ok(Some(Mark { ms, price }))
    }

    // A bounded same-contract REST overlap repairs a disconnected stream.
    // Bitget transaction IDs increase, but are not consecutive integers.
    pub(crate) fn recovery_url(&self, anchor: Print) -> Result<String> {
        let id = self.wire_symbol()?;
        Ok(match self.venue {
            Venue::Gate => {
                format!("https://api.gateio.ws/api/v4/futures/usdt/trades?contract={id}&limit=1000")
            }
            Venue::Bitget => format!(
                "https://api.bitget.com/api/v2/mix/market/fills-history?productType=USDT-FUTURES&symbol={id}&limit=1000"
            ),
            Venue::Okx => {
                format!("https://openapi.okx.com/api/v5/market/trades?instId={id}&limit=500")
            }
            Venue::Binance => format!(
                "https://fapi.binance.com/fapi/v1/aggTrades?symbol={id}&fromId={}&limit=1000",
                anchor.id
            ),
        })
    }

    pub(crate) fn recover(
        &self,
        bytes: &[u8],
        anchor: Print,
        required: Option<Print>,
    ) -> Result<Vec<Print>> {
        let value: Value = serde_json::from_slice(bytes)?;
        let id = self.wire_symbol()?;
        let rows = match self.venue {
            Venue::Gate | Venue::Binance => &value,
            Venue::Okx | Venue::Bitget => {
                ensure!(
                    value["code"]
                        == if self.venue == Venue::Bitget {
                            "00000"
                        } else {
                            "0"
                        },
                    "交易所拒绝逐笔补读"
                );
                &value["data"]
            }
        }
        .as_array()
        .context("逐笔补读缺少成交")?;
        ensure!(rows.len() <= 1000, "补读记录过多");
        let key = match self.venue {
            Venue::Gate => "id",
            Venue::Binance => "a",
            _ => "tradeId",
        };
        let mut last = None;
        let mut out = Vec::new();
        let mut matched = required.is_none();
        for n in 0..rows.len() {
            let row = &rows[if self.venue == Venue::Binance {
                n
            } else {
                rows.len() - 1 - n
            }];
            let seq = integer(&row[key])?;
            if last.is_none() && seq != anchor.id {
                continue;
            }
            if let Some(prev) = last {
                ensure!(
                    seq > prev && (self.venue == Venue::Bitget || seq - prev == 1),
                    "补读成交编号不连续"
                );
            }
            last = Some(seq);
            let (ms, price, amount, multiplier) = match self.venue {
                Venue::Gate => {
                    ensure!(row["contract"] == id, "补读合约不匹配");
                    if row["is_internal"] == true {
                        ensure!(seq != anchor.id, "补读锚点为内部成交");
                        continue;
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
                        self.contract,
                    )
                }
                Venue::Okx => {
                    ensure!(row["instId"] == id, "补读合约不匹配");
                    (
                        integer(&row["ts"])?,
                        number(&row["px"])?,
                        number(&row["sz"])?,
                        self.contract,
                    )
                }
                Venue::Bitget => {
                    ensure!(row["symbol"] == id, "补读合约不匹配");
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
            }
        }
        ensure!(last.is_some(), "公开成交未覆盖最后一次逐笔记录");
        ensure!(matched, "最新成交仍未发布，无法核实中间成交");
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
                f.recover(encode(&[10, 13]).as_bytes(), p(10), Some(p(13)))
                    .is_ok(),
                venue == "bitget"
            );
        }
        Ok(())
    }
}
