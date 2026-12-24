//! Bounded, backwards paging for research tools. Bar timestamps in the
//! report are exclusive closes; midnight belongs to the previous UTC day.
use crate::{backtest::Summary, engine::money};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use parquet::{
    column::reader::ColumnReader,
    file::reader::{FileReader, SerializedFileReader},
    record::{Row, RowAccessor},
};
use serde_json::{Value, json};
use std::{fs::File, path::Path};

fn fill(r: &Row) -> Result<Value> {
    Ok(
        json!({"order_id":r.get_long(0)?,"signal_at":r.get_long(1)?,"at":r.get_long(2)?,
        "visible_at":r.get_long(3)?,"action":r.get_string(4)?,"side":r.get_string(5)?,
        "reason":r.get_string(6)?,"lots":r.get_long(7)?,"remaining":r.get_long(8)?,
        "units":r.get_double(9)?,"price":r.get_double(10)?,"fee":r.get_double(11)?,
        "realized":r.get_double(12)?,"cash":r.get_double(13)?}),
    )
}

pub(super) fn page(dir: &Path, signals: bool, before: Option<u64>, limit: u32) -> Result<Value> {
    let file = if signals {
        "evidence.parquet"
    } else {
        "trades.parquet"
    };
    let reader =
        SerializedFileReader::new(File::open(dir.join(file)).context("该报告没有这项明细")?)?;
    let total = reader.metadata().file_metadata().num_rows() as u64;
    let before = before.unwrap_or(total);
    ensure!(before <= total, "分页位置无效");
    let start = before.saturating_sub(u64::from(limit));
    let mut rows = Vec::<Value>::new();
    let mut first = 0;
    for (i, group) in reader.metadata().row_groups().iter().enumerate() {
        if first >= before {
            break;
        }
        let end = first + group.num_rows() as u64;
        if end > start {
            let group = reader.get_row_group(i)?;
            let offset = start.saturating_sub(first);
            let count = before.min(end) - first - offset;
            for row in group
                .get_row_iter(None)?
                .skip(offset as usize)
                .take(count as usize)
            {
                let r = row?;
                rows.push(if signals {
                    serde_json::from_str(r.get_string(1)?)?
                } else {
                    fill(&r)?
                });
            }
        }
        first = end;
    }
    ensure!(rows.len() as u64 == before - start, "报告分页不完整");
    let key = if signals { "signals" } else { "fills" };
    Ok(json!({(key):rows,"before":start,"total":total}))
}

pub(crate) fn rows(dir: &Path, signals: bool, before: Option<u64>, limit: u32) -> Result<Value> {
    page(
        dir,
        signals,
        before,
        if signals { limit.min(10) } else { limit },
    )
}

const DAY: i64 = 86400;
#[derive(Default)]
struct Days {
    closes: Vec<(i64, f64)>,
}
impl Days {
    fn push(&mut self, ts: i64, equity: f64) {
        let day = (ts - 1).div_euclid(DAY) * DAY;
        if let Some(last) = self.closes.last_mut()
            && last.0 == day
        {
            last.1 = equity;
        } else {
            self.closes.push((day, equity));
        }
    }
    fn present(
        &self,
        start: i64,
        end: i64,
        capital: f64,
        before: Option<u64>,
        limit: u32,
    ) -> Result<Value> {
        let total = self.closes.len() as u64;
        let before = before.unwrap_or(total);
        ensure!(before <= total, "逐日分页位置无效");
        let from = before.saturating_sub(u64::from(limit));
        let mut days = Vec::new();
        let (mut wins, mut losses, mut flat, mut streak, mut longest) = (0, 0, 0, 0, 0);
        let mut open = capital;
        for (i, &(day, close)) in self.closes.iter().enumerate() {
            let full = start <= day && day + DAY <= end;
            let pnl = money(close - open);
            if full {
                if pnl > 0. {
                    wins += 1
                } else if pnl < 0. {
                    losses += 1
                } else {
                    flat += 1
                }
                streak = if pnl < 0. { streak + 1 } else { 0 };
                longest = longest.max(streak);
            }
            if (from..before).contains(&(i as u64)) {
                let date = DateTime::<Utc>::from_timestamp(day, 0)
                    .context("日期无效")?
                    .format("%Y-%m-%d")
                    .to_string();
                days.push(
                    json!({"date":date,"full_day":full,"opening_equity":open,"closing_equity":close,
                    "net_pnl":pnl,"return_pct":(open>0.).then(||100.*pnl/open)}),
                );
            }
            open = close;
        }
        let full = wins + losses + flat;
        Ok(
            json!({"basis":"UTC 盯市权益，汇总只统计完整自然日，包含未平仓浮盈亏",
            "full_days":full,"profitable_days":wins,"losing_days":losses,"flat_days":flat,
            "positive_day_pct":(full>0).then(||100.*f64::from(wins)/f64::from(full)),
            "max_consecutive_losing_days":longest,"days":days,"before":from,"total":total}),
        )
    }
}

pub(crate) fn daily(
    dir: &Path,
    summary: &Summary,
    before: Option<u64>,
    limit: u32,
) -> Result<Value> {
    let reader = SerializedFileReader::new(File::open(dir.join("equity.parquet"))?)?;
    let mut days = Days::default();
    // Read only the timestamp and mark-to-market columns in bounded blocks.
    for i in 0..reader.num_row_groups() {
        let group = reader.get_row_group(i)?;
        let (
            ColumnReader::Int64ColumnReader(mut times),
            ColumnReader::DoubleColumnReader(mut equity),
        ) = (group.get_column_reader(0)?, group.get_column_reader(5)?)
        else {
            anyhow::bail!("报告权益列格式错误")
        };
        let (mut t, mut v) = (Vec::new(), Vec::new());
        loop {
            t.clear();
            v.clear();
            let (n, _, _) = times.read_records(8192, None, None, &mut t)?;
            let (m, _, _) = equity.read_records(8192, None, None, &mut v)?;
            ensure!(n == m && t.len() == v.len(), "权益与时间列不完整");
            if n == 0 {
                break;
            }
            for (&at, &value) in t.iter().zip(&v) {
                if at > summary.start && at <= summary.end {
                    days.push(at, value);
                }
            }
        }
    }
    days.present(summary.start, summary.end, summary.capital, before, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn midnight_is_exclusive_and_partial_days_do_not_count() -> Result<()> {
        let mut d = Days::default();
        for (t, v) in [
            (DAY, 98.),
            (DAY + 60, 96.),
            (2 * DAY, 99.),
            (3 * DAY, 97.),
            (4 * DAY, 96.),
            (4 * DAY + 60, 110.),
        ] {
            d.push(t, v)
        }
        let page = d.present(60, 4 * DAY + 60, 100., None, 2)?;
        assert_eq!(page["total"], 5);
        assert_eq!(page["full_days"], 3);
        assert_eq!(page["profitable_days"], 1);
        assert_eq!(page["max_consecutive_losing_days"], 2);
        assert_eq!(page["days"][0]["net_pnl"], -1.);
        assert_eq!(page["days"][1]["full_day"], false);
        assert_eq!(page["before"], 3);
        Ok(())
    }
}
