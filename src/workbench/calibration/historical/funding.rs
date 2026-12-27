//! Settled funding for historical tapes and chart replays. Public Gate
//! candle archives can outlive the funding REST endpoint. Use funding_applies,
//! never the indicative funding_updates or a different venue's funding.
use crate::{
    domain::{Bar, Instrument},
    exchange::venue::Venue,
    workbench::{
        calibration::feed,
        history::{month_start, next_month},
        quotes,
    },
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use std::io::Read;

const HOUR: i64 = 3600;
const MAX_LAG: i64 = 5;

type Rates = Vec<(i64, f64)>;

fn decode(bytes: &[u8], month: i64, next: i64) -> Result<Rates> {
    const LIMIT: u64 = 128 * 1024;
    let mut csv = String::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .take(LIMIT + 1)
        .read_to_string(&mut csv)?;
    ensure!(csv.len() as u64 <= LIMIT, "Gate 资金费月档过大");
    let mut rows = Rates::new();
    for line in csv.lines() {
        let (ts, r) = line.split_once(',').context("Gate 资金费月档列缺失")?;
        let at = ts.parse::<i64>()?;
        let rate = r.parse::<f64>()?;
        ensure!(
            (month..next).contains(&at)
                && (-1.0..=1.0).contains(&rate)
                && rows.last().is_none_or(|&(t, _)| t / HOUR < at / HOUR),
            "Gate 资金费月档时间或费率异常"
        );
        rows.push((at, rate));
    }
    Ok(rows)
}

// A contract can change its settlement interval. Check the portion we
// actually need, including both edges, without imposing today's cadence.
fn covered(rows: &[(i64, f64)], from: i64, to: i64, next: i64) -> bool {
    let start = rows.partition_point(|r| r.0 < from).saturating_sub(1);
    let Some(&(first, _)) = rows.get(start) else {
        return false;
    };
    if first > from && first / HOUR != from / HOUR {
        return false;
    }
    let mut previous = first;
    // Bracket even a short requested interval. A missing settlement may be
    // hidden between two otherwise valid rows outside the selected dates.
    for at in rows[start + 1..].iter().map(|r| r.0).chain([next]) {
        if previous >= to {
            break;
        }
        if at / HOUR - previous / HOUR > 8 {
            return false;
        }
        previous = at;
    }
    previous >= to
}

async fn archived(inst: &Instrument, month: i64, next: i64) -> Result<Rates> {
    let contract = Venue::Gate.contract(&inst.symbol)?;
    let stamp = DateTime::<Utc>::from_timestamp(month, 0).context("资金费日期越界")?;
    let date = stamp.format("%Y%m");
    let url = format!(
        "https://download.gatedata.org/futures_usdt/funding_applies/{date}/{contract}-{date}.csv.gz"
    );
    decode(&quotes::fetch(url, 3600).await?, month, next)
}

// Rates use (start, end]. Monthly files use [month, next), including
// the first actual settlement in a new month, even at exactly midnight.
pub(in crate::workbench::calibration) async fn history(
    inst: &Instrument,
    start: i64,
    end: i64,
) -> Result<Rates> {
    let now = Utc::now().timestamp();
    if inst.exchange != "gate" || start >= month_start(now)? {
        return feed::rates(inst, start, end).await;
    }
    ensure!(
        start >= 1514764800 && start < end && end <= now,
        "资金费历史区间无效"
    );
    let mut from = start + 1;
    let mut out = Rates::new();
    while from <= end {
        let month = month_start(from)?;
        let next = next_month(from)?;
        let to = next.min(end + 1);
        if next > now {
            out.extend(feed::rates(inst, from - 1, end).await?);
            break;
        }
        let rows = match archived(inst, month, next).await {
            Ok(rows) if covered(&rows, from, to, next) => Some(rows),
            Ok(_) => None,
            Err(e) if quotes::missing(&e) || quotes::temporary(&e) => None,
            Err(e) => return Err(e),
        };
        if let Some(rows) = rows {
            out.extend(rows.into_iter().filter(|(at, _)| (from..to).contains(at)));
        } else {
            ensure!(
                from >= now - 180 * 86400,
                "Gate 历史资金费月档未覆盖所选区间，无法核实结算"
            );
            out.extend(feed::rates(inst, from - 1, to - 1).await?);
        }
        from = to;
    }
    ensure!(
        out.windows(2).all(|p| p[0].0 < p[1].0),
        "历史资金费结算重复"
    );
    Ok(out)
}

/// Keep the exchange's actual posting time. In historical Gate data only,
/// a rate posted a few seconds after the hour may use that hour's already
/// closed mark. Never round forward or skip a missing reference price.
pub(in crate::workbench::calibration) fn amounts(
    marks: &[Bar],
    mut rates: Rates,
    gate_history: bool,
) -> Result<Rates> {
    for (at, rate) in &mut rates {
        let i = marks.partition_point(|b| b.ts <= *at);
        let mark = i
            .checked_sub(1)
            .map(|i| &marks[i])
            .filter(|b| {
                b.visible() <= *at
                    && (b.ts == *at
                        || gate_history
                            && b.ts % HOUR == 0
                            && (1..=MAX_LAG).contains(&(*at - b.ts)))
            })
            .with_context(|| format!("资金费缺少对应结算标记价（交易所时间 {at}）"))?;
        *rate *= mark.close;
    }
    Ok(rates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(text: &str) -> Result<Vec<u8>> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(text.as_bytes())?;
        Ok(gz.finish()?)
    }
    fn mark(ts: i64, close: f64) -> Bar {
        Bar {
            ts,
            open: close,
            high: close,
            low: close,
            close,
            ..Bar::default()
        }
    }

    #[test]
    fn funding_matches_only_already_visible_marks_and_keeps_the_real_timestamp() -> Result<()> {
        let t = 1_793_980_800;
        let marks = [mark(t, 2229.76), mark(t + 900, 2221.04)];
        for lag in 0..=5 {
            let rate = vec![(t + lag, 0.000004)];
            let amount = amounts(&marks, rate.clone(), true)?;
            assert_eq!(amount, [(t + lag, 0.000004 * 2229.76)]);
            assert_eq!(amounts(&marks, rate, false).is_ok(), lag == 0);
        }
        for at in [t - 1, t + 6, t + 901] {
            assert!(amounts(&marks, vec![(at, 0.001)], true).is_err());
        }
        let mut late = marks;
        late[0].visible_at = Some(t + 3);
        assert!(amounts(&late, vec![(t + 1, 0.01)], true).is_err());
        assert!(amounts(&marks[1..], vec![(t + 1, 0.01)], true).is_err());
        Ok(())
    }

    #[test]
    fn settled_month_accepts_changes_of_interval_and_rejects_missing_or_invalid_rows() -> Result<()>
    {
        let t = 1_793_491_200;
        let n = t + 86400;
        let r = decode(
            &zipped(
                "1793491200,0.000011\n1793520001,0.000032\n1793548800,-0.0001\n1793563200,0\n",
            )?,
            t,
            n,
        )?;
        assert!(covered(&r, t, n, n));
        assert!(covered(&r, t + 1, t + 90, n));
        assert!(!covered(&[r[0], r[2]], t + 8 * HOUR, t + 8 * HOUR + 30, n));
        assert!(!covered(&r[..2], t + 18 * HOUR, t + 19 * HOUR, n));
        assert!(!covered(&r[2..], t, t + 1, n));
        assert!(!covered(&[], t, t + 1, n));
        for text in [
            "1793491200,NaN\n",
            "1793491199,0.0001\n",
            "1793577600,0.0001\n",
            "1793491200,0.1\n1793491201,0.2\n",
            "1793491200,1.1\n",
            "1793491200,0.02,0.01,20\n",
        ] {
            assert!(decode(&zipped(text)?, t, n).is_err());
        }
        let mut raw = zipped("1793491200,0.001\n")?;
        raw.pop();
        assert!(decode(&raw, t, n).is_err());
        Ok(())
    }
}
