//! A disposable visual estimate from the chart's OHLCV, never input to a
//! checkpoint, an order, an account or a verified signal history.
use super::{Api, market};
use crate::{
    domain::Bar,
    learning::Sampler,
    strategy::Timing,
    workbench::{calibration, profile, replay::Settings},
};
use anyhow::{Result, ensure};
use axum::Json;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

static SLOTS: Semaphore = Semaphore::const_new(2);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    symbol: String,
    profile: Value,
    frame: u32,
    as_of: i64,
    bars: Vec<Bar>,
    #[serde(default)]
    warmup: Vec<Bar>,
}

pub(super) async fn markers(Json(window): Json<Window>) -> Api<Json<Value>> {
    let Ok(slot) = SLOTS.try_acquire() else {
        return Ok(Json(json!({"status":"busy"})));
    };
    let result = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        estimate(window, market::now())
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

fn chart_bar(bar: &Bar, seconds: u32) -> Result<()> {
    ensure!(
        bar.visible_at.is_none()
            && bar.funding_bps.is_none()
            && bar.liquidity_lots.is_none()
            && bar.mark.is_none(),
        "预览 K 线来源异常"
    );
    bar.validate(seconds)
}

fn estimate(w: Window, now: i64) -> Result<Value> {
    let width = i64::from(w.frame);
    ensure!(
        matches!(width, 60 | 300 | 900 | 1800 | 3600 | 14400 | 86400)
            && (1..=2048).contains(&w.bars.len())
            && w.warmup.len() <= 2048
            && (1..=now + 3).contains(&w.as_of),
        "预览时段无效"
    );
    let (plan, equity, at_close) = if calibration::selected(&w.profile) {
        let c = calibration::compile(&w.profile)?;
        (
            c.plan,
            c.recipe.reference.accounting.capital,
            c.recipe.sample_closes,
        )
    } else {
        let (plan, sim) = profile::compile(&w.profile, &w.symbol, &Settings::default())?;
        (plan, sim.capital, true)
    };
    let period = i64::from(plan.strategy.period_secs);
    ensure!(plan.strategy.symbol == w.symbol, "策略与预览合约不一致");
    let unsupported = || json!({"status":"unavailable","rows":[]});
    // Browser candles carry a single chart's OHLCV and no contract OI.
    // They cannot be used as a substitute for the selected exchange inputs.
    if period % width != 0
        || profile::data_sources(&w.profile)?.is_some_and(|s| s.custom_bars())
        || plan.library.uses_open_interest()
    {
        return Ok(unsupported());
    }
    let Ok(mut clock) = Sampler::new(&plan) else {
        // References, event filters and multi-timeframe rules require the
        // original feeds. The ordinary history reader owns those markers.
        return Ok(unsupported());
    };
    // A one-minute viewport of a slow strategy may require thousands
    // of minutes to prime the clock. Consume verified-grid, pre-window
    // strategy-period candles directly. Never emit their signals.
    let first = w.bars[0].ts;
    let prefix = i64::try_from(w.warmup.len())?;
    let mut complete = 0;
    for (i, mut bar) in w.warmup.into_iter().enumerate() {
        chart_bar(&bar, plan.strategy.period_secs)?;
        ensure!(
            first.checked_sub((prefix - i as i64) * period) == Some(bar.ts),
            "预热行情未连续覆盖至预览起点"
        );
        bar.ts += period;
        clock.commit(&plan, bar, period);
        complete += 1;
    }
    let mut previous = None;
    let mut rows = vec![];
    let mut gaps = 0;
    let cutoff = w.as_of.min(now);
    for mut bar in w.bars {
        let open = bar.ts;
        ensure!(
            open <= cutoff && previous.is_none_or(|last| open >= last),
            "预览 K 线时间异常"
        );
        chart_bar(&bar, w.frame)?;
        if previous.is_some_and(|last| last != open) {
            clock = Sampler::new(&plan)?;
            complete = 0;
            gaps += 1;
        }
        let close = open + width;
        previous = Some(close);
        let forming = close > cutoff;
        let boundary = close % period == 0 && !forming;
        bar.ts = close.min(cutoff);
        let side = if forming {
            if open < cutoff && plan.strategy.timing == Timing::Intrabar {
                clock.preview(&plan, bar, equity)
            } else {
                None
            }
        } else {
            let first = (!boundary)
                .then(|| clock.evaluate(&plan, bar, equity, false))
                .flatten();
            clock.commit(&plan, bar, width);
            if boundary {
                complete += 1;
            }
            if boundary && at_close {
                clock.evaluate(&plan, bar, equity, true)
            } else {
                first
            }
        };
        if let Some(side) = side {
            rows.push(
                json!({"ts":bar.ts,"open":open,"side":side,"price":bar.close,"forming":forming}),
            );
        }
    }
    Ok(
        json!({"status":"ready","kind":"chart_candidates","profile_id":w.profile["id"],
        "symbol":w.symbol,"frame":w.frame,"as_of":cutoff,"period":period,"gaps":gaps,
        "warmup":plan.strategy.warmup.max(plan.strategy.clean_warmup),"complete":complete,"rows":rows}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: i64 = 1_704_067_200;
    fn sample(index: i64) -> Bar {
        Bar {
            ts: START + index * 300,
            open: 100.,
            high: 102.,
            low: 99.,
            close: 101.,
            volume: 3.,
            ..Default::default()
        }
    }
    fn input(count: i64) -> Window {
        let mut profile = calibration::tests::profile();
        profile["rules"]["first"] = json!(true);
        Window {
            symbol: "ETH_USDT".to_string(),
            profile,
            frame: 300,
            as_of: START + count * 300,
            bars: (0..count).map(sample).collect(),
            warmup: vec![],
        }
    }
    #[test]
    fn single_chart_cannot_substitute_for_a_configured_signal_basket() -> Result<()> {
        for mode in ["custom", "priority"] {
            let mut w = input(33);
            w.profile["data_sources"] = json!({
                "price":{"mode":mode,"exchanges":["okx","gate"]}
            });
            let result = estimate(w, START + 33 * 300)?;
            assert_eq!(result["status"], "unavailable");
            assert_eq!(result["rows"], json!([]));
        }
        Ok(())
    }
    #[test]
    fn raw_markers_are_causal_and_cannot_be_confused_with_a_fill() -> Result<()> {
        let mut w = input(33);
        w.as_of -= 245;
        let during = estimate(w, START + 33 * 300)?;
        assert_eq!(during["kind"], "chart_candidates");
        let rows = during["rows"].as_array().unwrap();
        assert!(
            !rows.is_empty()
                && rows
                    .iter()
                    .all(|r| r["side"] == 1 && r.get("order").is_none())
        );
        let last = rows.last().unwrap();
        assert_eq!(last["forming"], true);
        assert_eq!(last["ts"], START + 32 * 300 + 55);
        let mut only_close = input(33);
        only_close.profile["rules"]["timing"] = json!("close");
        only_close.as_of -= 245;
        let v = estimate(only_close, START + 33 * 300)?;
        let rows = v["rows"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.iter().all(|r|r["forming"]==false && r["ts"].as_i64().unwrap()<=START+32*300));
        let closed = estimate(input(33), START + 33 * 300)?;
        assert_eq!(
            closed["rows"].as_array().unwrap().last().unwrap()["ts"],
            START + 33 * 300
        );
        Ok(())
    }
    #[test]
    fn strategy_period_history_primes_a_short_view_without_emitting_prior_signals() -> Result<()> {
        let mut w = input(33);
        w.frame = 60;
        w.bars = vec![sample(32)];
        w.warmup = (0..32).map(sample).collect();
        let now = w.as_of;
        let page = estimate(w, now)?;
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["open"], START + 32 * 300);
        let mut w = input(1);
        w.warmup = vec![sample(0)];
        assert!(estimate(w, now).is_err());
        let mut w = input(1);
        w.warmup = vec![sample(-2)];
        assert!(estimate(w, now).is_err());
        Ok(())
    }
    #[test]
    fn holes_reset_warmup_and_untrusted_inputs_cannot_advance_the_clock() -> Result<()> {
        let now = START + 34 * 300;
        let mut w = input(34);
        w.bars.remove(28);
        let page = estimate(w, now)?;
        assert_eq!(page["gaps"], 1);
        assert!(
            page["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["open"].as_i64().unwrap() < START + 28 * 300)
        );
        let mut w = input(34);
        w.bars[2].mark = Some(100.);
        assert!(estimate(w, now).is_err());
        let mut w = input(34);
        w.bars.swap(0, 1);
        assert!(estimate(w, now).is_err());
        let mut w = input(34);
        w.frame = 900;
        assert_eq!(estimate(w, now)?["status"], "unavailable");
        assert!(estimate(input(35), now).is_err());
        assert!(estimate(input(2049), START + 2049 * 300).is_err());
        Ok(())
    }
}
