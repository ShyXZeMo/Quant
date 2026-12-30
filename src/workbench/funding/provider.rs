//! Funding comes from the venue whose position is being valued. Forecasts
//! identify the next cutoff only. Debit a position with a published rate.
use crate::exchange::venue::Venue;
use crate::market::funding::{Outcome, Rate, Request, Waiting};
use crate::{domain::Instrument, workbench::quotes};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;

async fn public(url: String, ttl: u64) -> Result<Value> {
    let bytes = quotes::funding(url, ttl).await?;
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

fn history_url(venue: Venue, id: &str) -> String {
    match venue {
        Venue::Gate => {
            format!("https://api.gateio.ws/api/v4/futures/usdt/funding_rate?contract={id}&limit=50")
        }
        Venue::Bitget => format!(
            "https://api.bitget.com/api/v3/market/history-fund-rate?category=USDT-FUTURES&symbol={id}&limit=50"
        ),
        Venue::Okx => format!(
            "https://openapi.okx.com/api/v5/public/funding-rate-history?instId={id}&limit=50"
        ),
        Venue::Binance => {
            format!("https://fapi.binance.com/fapi/v1/fundingRate?symbol={id}&limit=50")
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Calendar {
    next: i64,
    period: i64,
}

async fn calendar(venue: Venue, id: &str) -> Result<Calendar> {
    Ok(match venue {
        Venue::Gate => {
            let c = public(format!("{}/contracts/{id}", quotes::GATE), 15).await?;
            ensure!(c["name"] == id, "资金费合约不符");
            let n = c["funding_next_apply"]
                .as_f64()
                .context("缺少下次结算时间")?;
            ensure!(n.fract() == 0., "资金费时间无效");
            Calendar {
                next: n as i64,
                period: int(&c["funding_interval"])?,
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
                period: if let Ok(previous) = seconds(&row["prevFundingTime"]) {
                    next - previous
                } else {
                    seconds(&row["nextFundingTime"])? - next
                },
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
        (1..=253402300799).contains(&next)
            && (1..=86400).contains(&period)
            && next % 3600 == 0
            && period % 3600 == 0
            && end > start,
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
pub(in crate::workbench) async fn rates(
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
    let raw = public(
        history_url(venue, &id),
        if expected.is_some() { 1 } else { 3 },
    )
    .await?;
    let rows = extend(
        venue,
        &id,
        decode(venue, &id, &raw)?,
        start,
        c.next.max(end),
    )
    .await?;
    select(rows, start, end, expected)
}

async fn extend(
    venue: Venue,
    id: &str,
    mut rows: Vec<(i64, f64)>,
    start: i64,
    anchor: i64,
) -> Result<Vec<(i64, f64)>> {
    let mut until = rows.first().context("交易所没有已结算的资金费记录")?.0;
    if until > start {
        if venue == Venue::Bitget {
            // Do not splice together pages with different numbering.
            rows.clear();
            until = anchor + 1;
        }
        let mut n = 1;
        while until > start {
            let raw = public(
                page(venue, id, until, n),
                if venue == Venue::Bitget { 3 } else { 3600 },
            )
            .await?;
            until = append(&mut rows, decode(venue, id, &raw)?, until)?;
            n += 1;
        }
    }
    rows.sort_by_key(|row| row.0);
    Ok(rows)
}

/// Inspect the realized history independently of the schedule. If the
/// calendar rolls early it must not discard an already-observed due time.
/// Gate's older records can be stamped just after the hour. Keep both clocks.
fn publication(
    venue: Venue,
    rows: &[(i64, f64)],
    req: Request,
    scheduled: Option<Window>,
    now: i64,
) -> Outcome {
    let lag = if venue == Venue::Gate { 5 } else { 0 };
    let mut matched = rows
        .iter()
        .filter(|(t, _)| (req.at..=req.at + lag).contains(t));
    if let Some(&(posted, value)) = matched.next() {
        if matched.next().is_some() || posted > now {
            return Outcome::Pending(Waiting::History);
        }
        return Outcome::Published(Rate {
            posted,
            value,
            mark: None,
        });
    }
    if req.expected || matches!(scheduled, Some(Window::Due(_))) {
        return Outcome::Pending(Waiting::Publication);
    }
    // A posting with an incompatible timestamp is neither a zero nor proof
    // of a non-paying interval. Retain it for operator review/retry.
    if rows.iter().any(|(t, _)| {
        (*t - req.at).abs() < 3600 && *t % 3600 != 0 && !(venue == Venue::Gate && *t % 3600 <= 5)
    }) {
        return Outcome::Pending(Waiting::History);
    }
    // Two distant records alone do not prove a free interval. Require
    // adjacent realized intervals of the same length on at least one side
    // and no contradictory interval. This also covers rolling calendars.
    let split = rows.partition_point(|r| r.0 < req.at);
    let hour = |n: usize| rows[n].0 / 3600;
    let adjacent = if split > 0 && split < rows.len() && rows[split].0 <= now {
        let gap = hour(split) - hour(split - 1);
        let before = (split >= 2).then(|| hour(split - 1) - hour(split - 2));
        let after = (split + 1 < rows.len()).then(|| hour(split + 1) - hour(split));
        (2..=24).contains(&gap)
            && (before.is_some() || after.is_some())
            && before.into_iter().chain(after).all(|d| d == gap)
    } else {
        false
    };
    if adjacent || matches!(scheduled, Some(Window::Between)) {
        Outcome::NotDue
    } else {
        Outcome::Pending(if scheduled.is_some() {
            Waiting::History
        } else {
            Waiting::Calendar
        })
    }
}

// Binance's realized record contains the mark for this funding charge.
// Prefer the exact published reference over a second kline request.
fn settlement_mark(venue: Venue, raw: &Value, id: &str, at: i64) -> Option<f64> {
    if venue != Venue::Binance {
        return None;
    }
    let mut matches = raw.as_array()?.iter().filter(|r| {
        r["symbol"] == id
            && seconds(&r["fundingTime"]).ok() == Some(at)
            && (r["rateType"].is_null() || r["rateType"] == "Regular")
    });
    let row = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    quotes::number(&row["markPrice"]).filter(|m| *m > 0.)
}
async fn history(venue: Venue, id: &str, at: i64) -> Result<(Vec<(i64, f64)>, Option<f64>)> {
    let raw = public(history_url(venue, id), 1).await?;
    let rows = decode(venue, id, &raw)?;
    // A liability can outlive the most recent page during an outage.
    let rows = if rows.first().is_some_and(|p| p.0 > at + 5) {
        extend(venue, id, rows, at, chrono::Utc::now().timestamp()).await?
    } else {
        rows
    };
    Ok((rows, settlement_mark(venue, &raw, id, at)))
}

/// Supply already-published pre-activation fees to the model warm-up.
/// Never wait for a missing settlement, and never extrapolate a rate.
pub(in crate::workbench) async fn recent(
    inst: &Instrument,
    from: i64,
    end: i64,
) -> Result<std::collections::BTreeMap<i64, f64>> {
    let venue = inst.exchange.parse::<Venue>()?;
    let id = venue.contract(&inst.symbol)?;
    let first = from.div_euclid(3600) * 3600 + 3600;
    if first > end {
        return Ok(Default::default());
    }
    let raw = public(history_url(venue, &id), 1).await?;
    let rows = decode(venue, &id, &raw)?;
    let until = end.min(chrono::Utc::now().timestamp());
    let mut known = std::collections::BTreeMap::new();
    // Native warm-up reads at most the last day. Older gaps are handled
    // by the normal historical checkpoint, not by a guessed online rate.
    for (posted, _) in &rows {
        let at = posted.div_euclid(3600) * 3600;
        if at >= first
            && at <= until
            && let Outcome::Published(r) = publication(
                venue,
                &rows,
                Request {
                    account_legs: 0,
                    previous: None,
                    at,
                    need_mark: false,
                    expected: false,
                },
                None,
                until,
            )
        {
            known.insert(at, r.value);
        }
    }
    Ok(known)
}

pub(super) async fn lookup(inst: &Instrument, req: Request) -> Result<Outcome> {
    let venue = inst.exchange.parse::<Venue>()?;
    let id = venue.contract(&inst.symbol)?;
    // Keep evidence that settlement was due even if the history endpoint
    // is unavailable until after the calendar has advanced.
    let schedule = async {
        if req.expected {
            return None;
        }
        let c = timeout(Duration::from_secs(5), calendar(venue, &id))
            .await
            .ok()?
            .ok()?;
        Some((
            window(c.next, c.period, req.at - 1, req.at).ok()?,
            c.next - c.period,
        ))
    };
    let (rows, scheduled) = tokio::join!(
        timeout(Duration::from_secs(12), history(venue, &id, req.at)),
        schedule
    );
    let (rows, mark) = match rows {
        Ok(Ok(rows)) => rows,
        _ if matches!(scheduled, Some((Window::Due(_), _))) => {
            return Ok(Outcome::Pending(Waiting::Publication));
        }
        _ => return Ok(Outcome::Pending(Waiting::Unavailable)),
    };
    // A schedule alone is insufficient when the exchange rolls early or
    // changes intervals. Require a published anchor for a non-paying hour.
    let lag = if venue == Venue::Gate { 5 } else { 0 };
    let scheduled = scheduled.map(|(w, last)| {
        if matches!(w, Window::Between)
            && !rows.iter().any(|(t, _)| (last..=last + lag).contains(t))
        {
            Window::History
        } else {
            w
        }
    });
    let mut result = publication(venue, &rows, req, scheduled, chrono::Utc::now().timestamp());
    if req.need_mark
        && let Outcome::Published(ref mut rate) = result
    {
        rate.mark = mark;
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::{Window::*, *};
    use serde_json::json;
    fn req(at: i64) -> Request {
        Request {
            account_legs: 0,
            previous: None,
            at,
            expected: false,
            need_mark: false,
        }
    }

    #[test]
    fn a_delayed_publication_is_neither_zero_nor_a_cancellation() {
        let earlier = [(3600, 0.001)];
        for venue in [Venue::Gate, Venue::Okx, Venue::Bitget, Venue::Binance] {
            assert_eq!(
                publication(venue, &earlier, req(7200), Some(Due(7200)), 7208),
                Outcome::Pending(Waiting::Publication)
            );
            assert_eq!(
                publication(venue, &earlier, req(7200), None, 7208),
                Outcome::Pending(Waiting::Calendar)
            );
            assert_eq!(
                publication(venue, &earlier, req(7200), Some(Between), 7208),
                Outcome::NotDue
            );
            let expected = Request {
                expected: true,
                ..req(7200)
            };
            assert_eq!(
                publication(
                    venue,
                    &[(3600, 0.001), (10800, 0.01)],
                    expected,
                    Some(Between),
                    11000
                ),
                Outcome::Pending(Waiting::Publication)
            );
            assert_eq!(
                publication(venue, &[(7200, 0.)], expected, Some(Between), 7220),
                Outcome::Published(Rate {
                    posted: 7200,
                    value: 0.,
                    mark: None
                })
            );
        }
    }

    #[test]
    fn a_gap_in_published_history_is_not_evidence_of_a_nonpaying_hour() {
        let sample =
            |rows: &[(i64, f64)]| publication(Venue::Gate, rows, req(10800), Some(History), 30000);
        assert_eq!(
            sample(&[(3600, 0.), (7200, 0.), (14400, 0.), (18000, 0.)]),
            Outcome::Pending(Waiting::History)
        );
        assert_eq!(
            sample(&[(7200, 0.), (14400, 0.)]),
            Outcome::Pending(Waiting::History)
        );
        assert_eq!(
            sample(&[(7202, 0.), (14400, 0.), (21600, 0.)]),
            Outcome::NotDue
        );
        assert!(window(10801, 3600, 10000, 10800).is_err());
        assert!(window(10800, 1, 10000, 10800).is_err());
    }

    #[test]
    fn cutoff_keeps_the_gate_posting_clock_but_never_borrows_another_rate() {
        let at = 7200;
        for lag in 1..=5 {
            let rows = [(at + lag, -0.001)];
            let got = publication(Venue::Gate, &rows, req(at), None, 7210);
            assert_eq!(
                got,
                Outcome::Published(Rate {
                    posted: at + lag,
                    value: -0.001,
                    mark: None
                })
            );
            for v in [Venue::Okx, Venue::Binance, Venue::Bitget] {
                assert!(matches!(
                    publication(v, &rows, req(at), None, 7210),
                    Outcome::Pending(_)
                ));
            }
            assert!(matches!(
                publication(Venue::Gate, &rows, req(at), None, at),
                Outcome::Pending(_)
            ));
        }
        for rows in [
            vec![(at, 0.), (at + 2, 0.001)],
            vec![(at + 6, 0.)],
            vec![(at - 1, 0.)],
        ] {
            assert!(matches!(
                publication(Venue::Gate, &rows, req(at), None, at + 10),
                Outcome::Pending(_)
            ));
        }
    }

    #[test]
    fn no_predicted_or_unrelated_fields_are_accepted() {
        assert!(decode(Venue::Okx,"X",&json!({"code":"0","data":[{"instId":"X","fundingTime":"7200000","fundingRate":"0.5"}]})).is_err());
        assert!(decode(Venue::Gate, "X", &json!([{"r":"NaN","t":7200}])).is_err());
        assert!(decode(Venue::Gate, "X", &json!([{"r":"1.1","t":7200}])).is_err());
        assert!(decode(Venue::Binance,"X",&json!([{"symbol":"X","fundingTime":7200000,"fundingRate":"0.1"},{"symbol":"X","fundingTime":7200001,"fundingRate":"0.2"}])).is_err());
    }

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

#[test]
fn settlement_mark_is_tied_to_the_realized_binance_contract_and_period() {
    use serde_json::json;
    let row = json!({"symbol":"ETHUSDT","fundingTime":3600000,"markPrice":"3456.123","rateType":"Regular"});
    let fetch = |r: &Value| settlement_mark(Venue::Binance, r, "ETHUSDT", 3600);
    assert_eq!(fetch(&json!([row])), Some(3456.123));
    assert_eq!(fetch(&json!([row, row])), None);
    assert_eq!(
        settlement_mark(Venue::Gate, &json!([row]), "ETHUSDT", 3600),
        None
    );
    for (field, bad) in [
        ("symbol", json!("BTCUSDT")),
        ("rateType", json!("Special")),
        ("fundingTime", json!(7200000)),
        ("markPrice", json!("NaN")),
        ("markPrice", json!("-1")),
    ] {
        let mut r = row.clone();
        r[field] = bad;
        assert_eq!(fetch(&json!([r])), None);
    }
}
