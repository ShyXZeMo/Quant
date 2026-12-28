//! Read-only attribution of individual entries. Never merge the independent
//! fills into the account ledger or feed the figures back to the strategy.
use super::{Executions, Research};
use crate::{
    backtest,
    config::Job,
    domain::{Bar, Instrument, Side},
    engine::{Signal, money},
    market::archive,
    storage::read_json,
};
use anyhow::{Context, Result, ensure};
use parquet::{file::reader::SerializedFileReader, record::RowAccessor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, fs::File, path::Path};

pub(crate) static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    pub id: String,
    pub factor: String,
    pub notional: f64,
    pub slip_ticks: u16,
    pub target_fee_bps: f64,
}

struct Seed {
    order: u64,
    at: i64,
    side: Side,
    add: bool,
    line: f64,
}

#[derive(Serialize)]
struct Entry {
    order_id: u64,
    ts: i64,
    side: Side,
    add: bool,
    price: f64,
    qty: f64,
    stop: f64,
    target: f64,
    outcome: &'static str,
    minute: Option<i64>,
    trigger: Option<f64>,
    exit: Option<f64>,
    fees: Option<f64>,
    net: Option<f64>,
}

struct Model<'a> {
    spec: &'a Review,
    instrument: &'a Instrument,
    fee: f64,
}

impl Model<'_> {
    fn ticks(&self, price: f64) -> f64 {
        (price / self.instrument.tick_size).round()
    }

    fn open(&self, seed: &Seed, bar: Bar) -> Result<Entry> {
        let sign = seed.side.sign();
        let tick = self.instrument.tick_size;
        let entry = self.ticks(bar.open) + sign * f64::from(self.spec.slip_ticks);
        let stop = self.ticks(seed.line);
        let target = 2. * entry - stop;
        ensure!(
            entry > 0. && stop > 0. && target > 0. && (entry - stop) * sign > 0.,
            "订单 {} 的所选因子不在止损侧，无法计算对称目标价",
            seed.order
        );
        let price = money(entry * tick);
        let unit = self.instrument.units();
        let qty = money((self.spec.notional / (price * unit)).floor() * unit);
        ensure!(qty > 0., "单次名义金额不足一手");
        Ok(Entry {
            order_id: seed.order,
            ts: seed.at,
            side: seed.side,
            add: seed.add,
            price,
            qty,
            stop: money(stop * tick),
            target: money(target * tick),
            outcome: "open",
            minute: None,
            trigger: None,
            exit: None,
            fees: None,
            net: None,
        })
    }

    fn observe(&self, row: &mut Entry, bar: Bar) -> bool {
        let (high, low) = (self.ticks(bar.high), self.ticks(bar.low));
        let (stop, target) = (self.ticks(row.stop), self.ticks(row.target));
        // Limit orders have to trade through the level. Stops need only
        // touch it. An OHLC bar cannot order two hits within the minute.
        let (sl, tp) = match row.side {
            Side::Long => (low <= stop, high > target),
            Side::Short => (high >= stop, low < target),
        };
        if !sl && !tp {
            return false;
        }
        row.minute = Some(bar.ts - 60);
        if sl && tp {
            row.outcome = "ambiguous";
            return true;
        }
        let sign = row.side.sign();
        let (level, exit, rate) = if tp {
            row.outcome = "target";
            (row.target, row.target, self.spec.target_fee_bps / 10000.)
        } else {
            row.outcome = "stop";
            let slip = f64::from(self.spec.slip_ticks) * self.instrument.tick_size;
            (row.stop, money(row.stop - sign * slip), self.fee)
        };
        let fees = row.qty * (row.price * self.fee + exit * rate);
        row.trigger = Some(level);
        row.exit = Some(exit);
        row.fees = Some(money(fees));
        row.net = Some(money(row.qty * sign * (exit - row.price) - fees));
        true
    }
}

fn seeds(dir: &Path, job: &Job, factor: &str) -> Result<Vec<Seed>> {
    let fills = Executions::read(dir, job)?;
    ensure!(!fills.truncated, "报告成交过多，请缩短复核区间");
    let mut orders = HashMap::new();
    for fill in fills.rows {
        if !matches!(fill["action"].as_str(), Some("open" | "add")) {
            continue;
        }
        let order = fill["order_id"].as_u64().context("缺少委托编号")?;
        let at = fill["ts"].as_i64().context("缺少入场时点")?;
        let side = serde_json::from_value::<Side>(fill["side"].clone())?;
        ensure!(
            fill["signal_at"] == at && fill["visible_at"] == at,
            "仅支持收盘确认、下一根开盘入场的报告"
        );
        ensure!(
            orders
                .insert(order, (at, side, fill["action"] == "add"))
                .is_none(),
            "分次成交无法按单次核算"
        );
    }
    ensure!(
        (1..=4096).contains(&orders.len()),
        "复核需要 1 至 4096 次入场"
    );
    let mut items = Vec::with_capacity(orders.len());
    let reader = SerializedFileReader::new(File::open(dir.join("evidence.parquet"))?)?;
    for row in reader.into_iter() {
        let row = row?;
        let signal: Signal = serde_json::from_str(row.get_string(1)?)?;
        let Some(e) = signal.evidence else { continue };
        let Some(order) = e["order"]["id"].as_u64() else {
            continue;
        };
        let Some((at, side, add)) = orders.remove(&order) else {
            continue;
        };
        ensure!(
            signal.allowed && signal.ts == at && signal.visible_at <= at && signal.side == side,
            "成交与当时的信号不一致"
        );
        let line = e["indicators"][factor]["cur"]
            .as_f64()
            .context("已保存的信号缺少所选止损轨道")?;
        items.push(Seed {
            order,
            at,
            side,
            add,
            line,
        });
    }
    ensure!(orders.is_empty(), "缺少对应入场的已保存信号");
    items.sort_by_key(|s| (s.at, s.order));
    Ok(items)
}

pub(crate) fn calculate(dir: &Path, root: &Path, run: &Research, spec: Review) -> Result<Value> {
    ensure!(
        run.binance_daily() && run.sample_seconds == 60,
        "请先完成币安日档 1 分钟回测"
    );
    ensure!(
        (0.01..=1.0e9).contains(&spec.notional)
            && spec.slip_ticks <= 100
            && (0.0..=100.).contains(&spec.target_fee_bps),
        "名义金额、滑点或止盈费率超出范围"
    );
    backtest::verify(dir)?;
    let job: Job = read_json(&dir.join("job.json"))?;
    ensure!(
        job.strategy.indicators.iter().any(|i| i.id == spec.factor),
        "请指定该报告使用的止损轨道因子"
    );
    let id = job.data.archive.as_deref().context("报告缺少行情归档")?;
    let meta = archive::inspect(root, id)?;
    ensure!(
        meta.interval_secs == 60
            && meta.instrument == job.instrument
            && meta.instrument.exchange == "binance"
            && meta.instrument.symbol == run.symbol
            && meta.to == run.until
            && meta.rows <= 1_100_000
            && job.data.trade_from == Some(run.from)
            && job.data.replacements.is_empty(),
        "报告与归档合约、采样或区间不一致"
    );
    let entries = seeds(dir, &job, &spec.factor)?;
    let model = Model {
        spec: &spec,
        instrument: &job.instrument,
        fee: job.simulation.fee_bps / 10000.,
    };
    let mut hash = archive::TapeHash::default();
    let mut rows = Vec::with_capacity(entries.len());
    let mut active = Vec::<usize>::new();
    let mut checks = 0_usize;
    let mut cursor = meta.from;
    for bar in archive::open(root, &meta)? {
        let bar = bar?;
        ensure!(bar.ts == cursor, "归档分钟时间不连续");
        cursor += 60;
        hash.push(bar);
        if bar.ts <= run.from {
            continue;
        }
        while let Some(seed) = entries.get(rows.len())
            && seed.at == bar.ts - 60
        {
            active.push(rows.len());
            rows.push(model.open(seed, bar)?);
        }
        checks += active.len();
        ensure!(checks <= 25_000_000, "未平仓重叠过多，请缩短复核区间");
        active.retain(|i| !model.observe(&mut rows[*i], bar));
    }
    ensure!(
        cursor == run.until + 60 && hash.id(&job.instrument, 60)? == id,
        "行情内容与原始归档标识不一致"
    );
    ensure!(entries.len() == rows.len(), "入场时间超出有效归档");
    Ok(
        json!({"settings":spec,"symbol":run.symbol,"archive":id,"tick_size":job.instrument.tick_size,
        "fee_bps":job.simulation.fee_bps,"rows":rows}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle(high: f64, low: f64) -> Bar {
        Bar {
            ts: 180,
            visible_at: None,
            open: 100.,
            high,
            low,
            close: 100.,
            volume: 10.,
            mark: None,
            liquidity_lots: None,
            funding_bps: None,
        }
    }

    #[test]
    fn independent_entries_use_the_recorded_line_and_tick_rules() -> Result<()> {
        let instrument = Instrument {
            exchange: "binance".into(),
            symbol: "BTC_USDT".into(),
            tick_size: 0.1,
            lot_size: 0.001,
            contract_size: 1.,
        };
        let spec = Review {
            id: "test".into(),
            factor: "band".into(),
            notional: 100.,
            slip_ticks: 1,
            target_fee_bps: 1.6,
        };
        let m = Model {
            spec: &spec,
            instrument: &instrument,
            fee: 0.0004,
        };
        let long = Seed {
            order: 1,
            at: 120,
            side: Side::Long,
            add: false,
            line: 99.,
        };
        let short = Seed {
            order: 2,
            at: 120,
            side: Side::Short,
            add: true,
            line: 101.,
        };
        let mut a = m.open(&long, candle(100., 100.))?;
        assert_eq!((a.price, a.qty, a.target), (100.1, 0.999, 101.2));
        assert!(!m.observe(&mut a, candle(101.2, 99.1)));
        assert!(m.observe(&mut a, candle(101.3, 99.1)));
        assert_eq!(
            (a.minute, a.outcome, a.exit),
            (Some(120), "target", Some(101.2))
        );
        assert_eq!(
            a.fees,
            Some(money(0.999 * (100.1 * 0.0004 + 101.2 * 0.00016)))
        );
        let mut b = m.open(&short, candle(100., 100.))?;
        assert_eq!((b.price, b.target, b.add), (99.9, 98.8, true));
        assert!(!m.observe(&mut b, candle(100.9, 98.8)));
        assert!(m.observe(&mut b, candle(101., 98.8)));
        assert_eq!(
            (b.trigger, b.exit, b.outcome),
            (Some(101.), Some(101.1), "stop")
        );
        assert_eq!(b.net, Some(money(1.001 * (-1.2 - 201. * 0.0004))));
        let mut both = m.open(&short, candle(100., 100.))?;
        assert!(m.observe(&mut both, candle(101., 98.7)));
        assert_eq!(
            (both.outcome, both.net, both.fees),
            ("ambiguous", None, None)
        );
        assert!(
            m.open(&Seed { line: 98., ..short }, candle(100., 100.))
                .is_err()
        );
        Ok(())
    }
}
