//! Funding comes from the venue whose position is being valued. Forecasts
//! identify the next cutoff only. Debit a position with a published rate.
use super::{Instrument, quotes};
use crate::exchange::venue::Venue;
use anyhow::{Context, Result, ensure};
use serde_json::Value;

async fn public(url: String, ttl: u64) -> Result<Value> {
    let bytes = quotes::fetch(url, ttl).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn int(v: &Value) -> Result<i64> {
    v.as_i64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("缺少资金费时点或周期")
}

fn seconds(v: &Value) -> Result<i64> {
    let ms = int(v)?;
    ensure!((1000..=253402300799999).contains(&ms), "资金费时间无效");
    // Some venues timestamp the posting a few milliseconds after the boundary.
    Ok(ms / 1000)
}

fn hours(v: &Value) -> Result<i64> {
    let h = int(v)?;
    ensure!((1..=24).contains(&h), "资金费间隔无效");
    Ok(h * 3600)
}

fn data(venue: Venue, value: &Value) -> Result<&Value> {
    match venue {
        Venue::Bitget => ensure!(value["code"] == "00000", "Bitget 资金费接口未就绪"),
        Venue::Okx => ensure!(value["code"] == "0", "OKX 资金费接口未就绪"),
        _ => return Ok(value),
    }
    Ok(&value["data"])
}

struct Calendar {
    next: i64,
    period: i64,
    history: String,
}

async fn calendar(venue: Venue, id: &str) -> Result<Calendar> {
    Ok(match venue {
        Venue::Gate => {
            let c = quotes::gate_contract(id).await?;
            let n = c["funding_next_apply"]
                .as_f64()
                .context("缺少下次结算时间")?;
            ensure!(n.fract() == 0., "资金费时间无效");
            Calendar {
                next: n as i64,
                period: int(&c["funding_interval"])?,
                history: format!(
                    "https://api.gateio.ws/api/v4/futures/usdt/funding_rate?contract={id}&limit=50"
                ),
            }
        }
        Venue::Bitget => {
            let c = public(
                format!("https://api.bitget.com/api/v3/market/current-fund-rate?symbol={id}"),
                15,
            )
            .await?;
            let row = &data(venue, &c)?[0];
            ensure!(row["symbol"] == id, "Bitget 资金费合约不符");
            Calendar {
                next: seconds(&row["nextUpdate"])?,
                period: hours(&row["fundingRateInterval"])?,
                history: format!(
                    "https://api.bitget.com/api/v3/market/history-fund-rate?category=USDT-FUTURES&symbol={id}&limit=50"
                ),
            }
        }
        Venue::Okx => {
            let c = public(
                format!("https://openapi.okx.com/api/v5/public/funding-rate?instId={id}"),
                15,
            )
            .await?;
            let row = &data(venue, &c)?[0];
            ensure!(row["instId"] == id, "OKX 资金费合约不符");
            let next = seconds(&row["fundingTime"])?;
            Calendar {
                next,
                period: next - seconds(&row["prevFundingTime"])?,
                history: format!(
                    "https://openapi.okx.com/api/v5/public/funding-rate-history?instId={id}&limit=50"
                ),
            }
        }
        Venue::Binance => {
            let (c, overrides) = tokio::try_join!(
                public(
                    format!("https://fapi.binance.com/fapi/v1/premiumIndex?symbol={id}"),
                    15
                ),
                public("https://fapi.binance.com/fapi/v1/fundingInfo".into(), 120)
            )?;
            ensure!(c["symbol"] == id, "Binance 资金费合约不符");
            let period = overrides
                .as_array()
                .context("资金费调整列表无效")?
                .iter()
                .find(|r| r["symbol"] == id)
                .map(|r| hours(&r["fundingIntervalHours"]))
                .transpose()?
                .unwrap_or(8 * 3600);
            Calendar {
                next: seconds(&c["nextFundingTime"])?,
                period,
                history: format!(
                    "https://fapi.binance.com/fapi/v1/fundingRate?symbol={id}&limit=50"
                ),
            }
        }
    })
}

#[derive(Debug, PartialEq)]
enum Window {
    Between,
    History,
    Due(i64),
}
fn window(next: i64, period: i64, start: i64, end: i64) -> Result<Window> {
    ensure!(
        (1..=253402300799).contains(&next) && (1..=86400).contains(&period) && end > start,
        "资金费计划无效"
    );
    let last = if next <= end { next } else { next - period };
    Ok(if start < last && last <= end {
        Window::Due(last)
    } else if next > end && start >= next - period {
        Window::Between
    } else {
        Window::History
    })
}

fn decode(venue: Venue, id: &str, raw: &Value) -> Result<Vec<(i64, f64)>> {
    let mut list = data(venue, raw)?;
    if venue == Venue::Bitget && !list.is_array() {
        list = &list["resultList"];
    }
    let mut out = vec![];
    for item in list.as_array().context("缺少历史资金费")? {
        let (t, r) = match venue {
            Venue::Gate => (int(&item["t"])?, &item["r"]),
            Venue::Okx => {
                ensure!(item["instId"] == id, "资金费合约不符");
                (seconds(&item["fundingTime"])?, &item["realizedRate"])
            }
            Venue::Bitget | Venue::Binance => {
                ensure!(item["symbol"] == id, "资金费合约不符");
                let field = if venue == Venue::Bitget && !item["fundingRateTimestamp"].is_null() {
                    "fundingRateTimestamp"
                } else {
                    "fundingTime"
                };
                (seconds(&item[field])?, &item["fundingRate"])
            }
        };
        let rate = r
            .as_f64()
            .or_else(|| r.as_str()?.parse().ok())
            .context("资金费率无效")?;
        ensure!(
            (1..=253402300799).contains(&t) && (-1.0..=1.0).contains(&rate),
            "资金费率越界"
        );
        out.push((t, rate));
    }
    out.sort_by_key(|x| x.0);
    ensure!(
        out.windows(2).all(|v| v[0].0 < v[1].0),
        "资金费率结算时点重复"
    );
    Ok(out)
}

fn select(
    mut out: Vec<(i64, f64)>,
    start: i64,
    end: i64,
    expected: Option<i64>,
) -> Result<Vec<(i64, f64)>> {
    out.sort_by_key(|p| p.0);
    ensure!(
        out.first().is_some_and(|p| p.0 <= start) && out.windows(2).all(|v| v[0].0 < v[1].0),
        "资金费率未覆盖更新区间或重复"
    );
    out.retain(|(at, _)| *at > start && *at <= end);
    if let Some(due) = expected {
        ensure!(
            out.iter().any(|(t, _)| *t == due),
            "本期资金费尚未发布，不能跳过该次结算"
        );
    }
    Ok(out)
}

/// Walk backwards from an actual settlement. Bitget v3 only returns recent
/// rows, so page through its classic perpetual history for older ranges.
fn page(venue: Venue, id: &str, until: i64, n: u32) -> String {
    match venue {
        Venue::Gate => format!(
            "https://api.gateio.ws/api/v4/futures/usdt/funding_rate?contract={id}&limit=100&from={}&to={}",
            until - 96 * 3600,
            until - 1
        ),
        Venue::Okx => format!(
            "https://openapi.okx.com/api/v5/public/funding-rate-history?instId={id}&limit=100&after={}",
            until * 1000
        ),
        Venue::Bitget => format!(
            "https://api.bitget.com/api/v2/mix/market/history-fund-rate?symbol={id}&productType=USDT-FUTURES&pageSize=100&pageNo={n}"
        ),
        Venue::Binance => format!(
            "https://fapi.binance.com/fapi/v1/fundingRate?symbol={id}&startTime={}&endTime={}&limit=1000",
            (until - 990 * 3600) * 1000,
            until * 1000 - 1
        ),
    }
}
fn append(rows: &mut Vec<(i64, f64)>, mut older: Vec<(i64, f64)>, until: i64) -> Result<i64> {
    ensure!(
        older.last().is_some_and(|v| v.0 < until) && older.windows(2).all(|p| p[0].0 < p[1].0),
        "交易所资金费历史未覆盖所选区间或分页重复"
    );
    let next = older[0].0;
    rows.append(&mut older);
    Ok(next)
}
pub(in crate::workbench::calibration) async fn rates(
    inst: &Instrument,
    start: i64,
    end: i64,
) -> Result<Vec<(i64, f64)>> {
    let venue = inst.exchange.parse::<Venue>()?;
    let id = venue.contract(&inst.symbol)?;
    let c = calendar(venue, &id).await?;
    let expected = match window(c.next, c.period, start, end)? {
        Window::Between => return Ok(vec![]),
        Window::Due(t) => Some(t),
        Window::History => None,
    };
    let raw = public(c.history, if expected.is_some() { 1 } else { 3 }).await?;
    let mut rows = decode(venue, &id, &raw)?;
    let mut until = rows.first().context("交易所没有已结算的资金费记录")?.0;
    if until > start {
        if venue == Venue::Bitget {
            // Do not splice together pages with different numbering.
            rows.clear();
            until = c.next.max(end) + 1;
        }
        let mut n = 1;
        while until > start {
            let raw = public(
                page(venue, &id, until, n),
                if venue == Venue::Bitget { 3 } else { 3600 },
            )
            .await?;
            until = append(&mut rows, decode(venue, &id, &raw)?, until)?;
            n += 1;
        }
    }
    select(rows, start, end, expected)
}

#[cfg(test)]
mod tests {
    use super::{Window::*, *};
    use serde_json::json;
    #[test]
    fn funding_boundary_is_required_before_and_after_the_schedule_rolls() {
        for next in [7200, 10800] {
            assert_eq!(window(next, 3600, 7190, 7200).unwrap(), Due(7200));
        }
        assert_eq!(window(10800, 3600, 7200, 7210).unwrap(), Between);
        assert_eq!(window(10800, 3600, 3600, 3610).unwrap(), History);
        assert!(window(0, 3600, 7200, 7210).is_err());
    }
    #[test]
    fn history_pages_preserve_rates_and_reject_repeated_boundaries() -> Result<()> {
        let mut rows = vec![(10800, 0.1), (14400, -0.02)];
        let page = decode(
            Venue::Bitget,
            "X",
            &json!({"code":"00000","data":[
            {"symbol":"X","fundingTime":"7200000","fundingRate":"-0.03"},
            {"symbol":"X","fundingTime":"3600000","fundingRate":"0"}]}),
        )?;
        assert_eq!(append(&mut rows, page, 10800)?, 3600);
        assert!(append(&mut rows, vec![(3600, 0.)], 3600).is_err());
        assert!(append(&mut rows, vec![], 3600).is_err());
        assert_eq!(
            select(rows, 3600, 10800, Some(10800))?,
            [(7200, -0.03), (10800, 0.1)]
        );
        Ok(())
    }
    #[test]
    fn debit_only_the_realized_rate_once_on_the_correct_market() -> Result<()> {
        let settled = |venue, id: &str, raw: &Value, start, end, expected| {
            select(decode(venue, id, raw)?, start, end, expected)
        };
        let rows = [
            (Venue::Gate, json!([{"r":"0.01","t":7200},{"r":0,"t":3600}])),
            (
                Venue::Bitget,
                json!({"code":"00000","data":{"resultList":[
            {"symbol":"X","fundingRateTimestamp":"7200000","fundingRate":"0.01"},
            {"symbol":"X","fundingRateTimestamp":"3600000","fundingRate":"0"}]}}),
            ),
            (
                Venue::Okx,
                json!({"code":"0","data":[
            {"instId":"X","fundingTime":"7200000","fundingRate":"0.02","realizedRate":"0.01"},
            {"instId":"X","fundingTime":"3600000","realizedRate":"0"}]}),
            ),
            (
                Venue::Binance,
                json!([{"symbol":"X","fundingTime":3600000,"fundingRate":"0"},
            {"symbol":"X","fundingTime":7200001,"fundingRate":"0.01"}]),
            ),
        ];
        for (v, row) in rows {
            assert_eq!(
                settled(v, "X", &row, 7190, 7200, Some(7200))?,
                vec![(7200, 0.01)]
            );
            assert!(settled(v, "X", &row, 7200, 7210, None)?.is_empty());
            assert!(settled(v, "X", &row, 7200, 10800, Some(10800)).is_err());
            if v != Venue::Gate {
                assert!(settled(v, "Y", &row, 7190, 7200, None).is_err());
            }
        }
        Ok(())
    }
}
