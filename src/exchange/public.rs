//! Read-only perpetual candle formats. Never accepts URLs, credentials or signed requests.
use crate::domain::{Bar, Instrument};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::venue::Venue;
mod heartbeat;
pub(crate) mod history;
mod live;
mod marks;
mod spot;
pub(crate) mod tickers;
pub(crate) use heartbeat::Heartbeat;
pub(crate) mod precision;
pub(crate) mod trades;

pub struct Feed {
    venue: Venue,
    base: String,
    interval: u32,
    period: &'static str,
    contract: f64,
    historical: bool,
}

impl Feed {
    pub fn new(instrument: &Instrument, interval: u32) -> Result<Self> {
        Self::build(instrument, interval, false)
    }

    pub(crate) fn history(instrument: &Instrument, interval: u32) -> Result<Self> {
        Self::build(instrument, interval, true)
    }

    fn build(instrument: &Instrument, interval: u32, historical: bool) -> Result<Self> {
        instrument.validate()?;
        let base = instrument
            .symbol
            .strip_suffix("_USDT")
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            .context("公开行情使用大写合约名，例如 ETH_USDT")?
            .to_owned();
        let venue = instrument.exchange.parse::<Venue>()?;
        let period = match interval {
            1 if historical && venue == Venue::Okx => "1s",
            10 if matches!(venue, Venue::Gate) => "10s",
            86400 if matches!(venue, Venue::Gate | Venue::Binance) => "1d",
            60 => "1m",
            300 => "5m",
            900 => "15m",
            1800 => "30m",
            3600 if matches!(venue, Venue::Gate | Venue::Binance) => "1h",
            3600 => "1H",
            14400 if matches!(venue, Venue::Gate | Venue::Binance) => "4h",
            14400 => "4H",
            _ => bail!("所选交易所不支持该采集周期"),
        };
        Ok(Self {
            venue,
            base,
            interval,
            period,
            contract: instrument.contract_size,
            historical,
        })
    }

    pub(crate) fn period(&self) -> &'static str {
        self.period
    }

    pub(crate) fn page_size(&self) -> i64 {
        match self.venue {
            Venue::Gate => 1800,
            Venue::Binance => 499,
            Venue::Okx => 300,
            Venue::Bitget if self.historical => 98,
            Venue::Bitget => 498,
        }
    }

    /// Half-open window of candle *open* instants [start, end), in seconds.
    pub fn url(&self, start: i64, end: i64) -> String {
        let (b, p) = (&self.base, self.period);
        let (lo, hi) = (start * 1000, end * 1000);
        // Bitget excludes the start and can include the next open. Request
        // a padded range and filter on close time when decoding.
        let before_lo = (lo - i64::from(self.interval) * 1000).max(0);
        match self.venue {
            Venue::Gate => format!(
                "https://api.gateio.ws/api/v4/futures/usdt/candlesticks?contract={b}_USDT&interval={p}&from={start}&to={}",
                end - 1
            ),
            Venue::Binance => format!(
                "https://fapi.binance.com/fapi/v1/klines?symbol={b}USDT&interval={p}&startTime={lo}&endTime={}&limit=500",
                hi - 1
            ),
            Venue::Bitget if self.historical => format!(
                "https://api.bitget.com/api/v3/market/history-candles?category=USDT-FUTURES&symbol={b}USDT&interval={p}&type=market&startTime={before_lo}&endTime={hi}&limit=100"
            ),
            Venue::Bitget => format!(
                "https://api.bitget.com/api/v3/market/candles?category=USDT-FUTURES&symbol={b}USDT&interval={p}&type=market&startTime={before_lo}&endTime={hi}&limit=500"
            ),
            Venue::Okx => format!(
                "https://openapi.okx.com/api/v5/market/history-candles?instId={b}-USDT-SWAP&bar={p}&after={hi}&limit=300"
            ),
        }
    }

    pub fn decode(&self, body: &[u8], start: i64, end: i64) -> Result<Vec<Bar>> {
        self.decode_rows(body, start, end, false)
    }

    fn decode_rows(&self, body: &[u8], start: i64, end: i64, display: bool) -> Result<Vec<Bar>> {
        let value: Value = serde_json::from_slice(body).context("公开行情返回了无效的 JSON")?;
        let rows = match self.venue {
            Venue::Bitget | Venue::Okx => {
                let success = if matches!(self.venue, Venue::Okx) {
                    "0"
                } else {
                    "00000"
                };
                ensure!(
                    value["code"] == success,
                    "交易所拒绝请求，状态码 {}",
                    value["code"]
                );
                &value["data"]
            }
            _ => &value,
        }
        .as_array()
        .context("缺少 K 线数组")?;
        // A fresh Bitget response can still end with a partially formed
        // candle after its nominal close. Require the next bucket's timestamp
        // during publication. Never use the successor's price or volume.
        let mut awaiting_roll = self.venue == Venue::Bitget
            && !self.historical
            && !display
            && value["requestTime"]
                .as_i64()
                .is_some_and(|t| t / 1000 < end + 10);
        let mut bars = Vec::with_capacity(rows.len());
        for row in rows {
            let bar = match self.venue {
                Venue::Gate => Bar {
                    ts: timestamp(&row["t"], 1, self.interval)?,
                    open: number(&row["o"])?,
                    high: number(&row["h"])?,
                    low: number(&row["l"])?,
                    close: number(&row["c"])?,
                    volume: number(&row["v"])? * self.contract,
                    ..Bar::default()
                },
                _ => {
                    let okx = matches!(self.venue, Venue::Okx);
                    if okx {
                        if !display && row[8] == "0" {
                            continue;
                        }
                        ensure!(
                            row[8] == "1" || (display && row[8] == "0"),
                            "缺少 K 线确认状态"
                        );
                    }
                    let ts = timestamp(&row[0], 1000, self.interval)?;
                    if self.venue == Venue::Bitget && ts > end {
                        if ts - i64::from(self.interval) == end {
                            awaiting_roll = false;
                        }
                        continue;
                    }
                    if matches!(self.venue, Venue::Binance) {
                        ensure!(
                            row[6].as_i64() == Some(ts * 1000 - 1),
                            "K 线结束时间与采样周期不符"
                        );
                    }
                    Bar {
                        ts,
                        open: number(&row[1])?,
                        high: number(&row[2])?,
                        low: number(&row[3])?,
                        close: number(&row[4])?,
                        volume: number(&row[if okx { 6 } else { 5 }])?,
                        ..Bar::default()
                    }
                }
            };
            if bar.ts > start && bar.ts <= end {
                bar.validate(self.interval)?;
                bars.push(bar);
            }
        }
        if awaiting_roll {
            bars.retain(|b| b.ts < end);
        }
        bars.sort_by_key(|b| b.ts);
        bars.dedup();
        Ok(bars)
    }
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .context("行情数值无效")
}
fn timestamp(v: &Value, scale: i64, interval: u32) -> Result<i64> {
    let ts = v
        .as_i64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("无效 K 线时间")?;
    ensure!(
        ts >= 0 && ts % scale == 0 && ts / scale < 253402300799,
        "时间精度或范围错误"
    );
    Ok(ts / scale + i64::from(interval))
}
