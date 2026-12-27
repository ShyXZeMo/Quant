//! Earlier public models for charts and historical reports. The cache
//! contains only fits of closed public prices, never a chart's decisions,
//! a live cursor, credentials or observations from another workspace.
use super::{
    dataset::{Bundle, Index},
    feed,
    historical::History,
    home, provision,
};
use crate::{
    domain::{decode, fingerprint},
    learning::price::{Ensemble, Prices, train},
    storage::write_json,
    workbench::history::cache::Cache,
};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

const DAY: i64 = 86400;
pub(super) const WEEK: i64 = 7 * DAY;

pub(super) fn eligible(data: &Bundle) -> bool {
    let i = &data.index;
    i.refresh.is_some()
        && i.reference.is_some()
        && !i.files.contains_key("outcomes.bin")
        && provision::is_trained(data)
}

pub(super) fn week(at: i64) -> i64 {
    at.div_euclid(WEEK) * WEEK
}

/// The original snapshot takes precedence from its own effective time.
/// Include the previous week when the request starts mid-week.
pub(super) fn cuts(from: i64, until: i64, original: i64) -> impl Iterator<Item = i64> {
    let end = until.min(original);
    let first = if from < end { week(from) } else { end };
    (first..end).step_by(WEEK as usize)
}

pub(super) fn read(path: &Path, at: i64) -> Result<Ensemble> {
    let model: Ensemble = decode(&home::read(path, 8 * 1024 * 1024)?)?;
    ensure!(model.cut == at, "历史模型生效时间不匹配");
    model.validate()?;
    Ok(model)
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ReplayFit {
    model: Ensemble,
    changes: Vec<crate::market::archive::Replacement>,
}

pub(super) async fn get(
    root: &Path,
    cache: &Cache,
    idx: &Index,
    venue: &str,
    at: i64,
    history: Option<&History<'_>>,
) -> Result<Ensemble> {
    let key = fingerprint(&(train::VERSION, venue, &idx.symbol, &idx.reference, at))?;
    // A chart never sees a fit built with cross-exchange input. Persist
    // the provenance with the model so a cached run reports the same gaps.
    let dir = root.join(if history.is_some() {
        "replay-fits-v1"
    } else {
        "public-fits-v1"
    });
    let path = dir.join(format!("{key}.json"));
    if path.try_exists()? {
        if let Some(tape) = history {
            let fit: ReplayFit = decode(&home::read(&path, 8 * 1024 * 1024)?)?;
            ensure!(fit.model.cut == at, "历史模型生效时间不匹配");
            fit.model.validate()?;
            tape.record(fit.changes)?;
            return Ok(fit.model);
        }
        return read(&path, at);
    }
    fs::create_dir_all(&dir)?;
    let asset = feed::contract(&idx.symbol, venue, 1.)?;
    let peer = feed::contract(
        idx.reference.as_deref().context("缺少价格参照合约")?,
        venue,
        1.,
    )?;
    let (asset, peer) = (&asset, &peer);
    let fit_tape = history.map(History::fork);
    let replay = fit_tape.as_ref();
    let inputs = |from| async move {
        if let Some(tape) = replay {
            return tokio::try_join!(
                tape.bars(asset, 300, from, at),
                tape.bars(peer, 300, from, at),
                tape.spot(asset, from, at)
            );
        }
        tokio::try_join!(
            feed::chart_range(cache, asset, 300, from, at),
            feed::chart_range(cache, peer, 300, from, at),
            feed::chart_spot(cache, asset, from, at)
        )
    };
    let mut from = at - train::LOOKBACK;
    let (a, b, c) = match inputs(from).await {
        Ok(data) => data,
        Err(error)
            if error
                .downcast_ref::<reqwest::Error>()
                .and_then(|e| e.status())
                == Some(reqwest::StatusCode::NOT_FOUND) =>
        {
            // A missing archive early in the lookback needn't hide a
            // recent week. The shorter fit remains strictly pre-window.
            from = at - 18 * DAY;
            inputs(from).await?
        }
        Err(error) => return Err(error),
    };
    let changes = fit_tape.map(History::finish).transpose()?;
    if let (Some(tape), Some(segments)) = (history, changes.as_ref()) {
        tape.record(segments.clone())?;
    }
    tokio::task::spawn_blocking(move || {
        let quotes =
            |bars: Vec<crate::domain::Bar>| bars.into_iter().map(feed::quote).collect::<Vec<_>>();
        let model = train::fit_history(
            &Prices {
                asset: &quotes(a),
                minute: &[],
                reference: &quotes(b),
                spot: &quotes(c),
            },
            from,
            at,
        )?;
        let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        if let Some(changes) = changes {
            write_json(
                &tmp,
                &ReplayFit {
                    model: model.clone(),
                    changes,
                },
            )?;
        } else {
            write_json(&tmp, &model)?;
        }
        fs::rename(tmp, path)?;
        Ok(model)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::calibration::{
        compile, historical,
        tests::{END, T, profile, seed},
    };
    use serde_json::json;

    #[test]
    fn weekly_models_cover_only_the_requested_past() {
        let edge = week(T);
        let plan = |from, to, original| cuts(from, to, original).collect::<Vec<_>>();
        assert_eq!(
            plan(edge - DAY, edge + 2 * WEEK, edge + DAY),
            [edge - WEEK, edge]
        );
        assert_eq!(plan(edge, edge + WEEK, edge + 2 * WEEK), [edge]);
        assert!(plan(edge + DAY, edge + WEEK, edge + DAY).is_empty());
        assert!(plan(edge, edge, edge + DAY).is_empty());
    }

    #[test]
    fn history_requires_a_matching_local_training_record_and_never_uses_private_outcomes()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        seed(dir);
        let mut data = Bundle::market(dir)?;
        let mut draft = profile();
        draft["components"]["price"] = json!({"kind":"ensemble","delay_secs":60});
        let c = compile(&draft)?;
        let mut run: super::super::Research = serde_json::from_value(json!({
            "profile":draft,"symbol":"ETH_USDT","exchange":"gate","from":T-7*DAY,"until":END,
            "sample_seconds":10,"signal_source":"gate","research_settings":{},"source":"",
            "rolling_snapshot":false,"start":"","end":""
        }))?;
        let now = END + 86400;
        assert!(historical::resolve(&data, &c, &mut run, false, now).is_err());
        data.index.refresh = Some(feed::FeedSpec {
            trade_volume: 1.,
            source_volume: 1.,
            price_venue: Some("gate".into()),
        });
        data.index.reference = Some("BTC_USDT".into());
        data.index.models.push(T);
        let name = format!("price/{T}.json");
        data.index.files.insert(name.clone(), "a".repeat(64));
        let record = json!({"version":train::VERSION,"prepared":END,"model":"aaaaaaaaaaaa",
            "from":T-train::LOOKBACK,"cut":T,"samples":2000,"calibration":300});
        write_json(&dir.join("training.json"), &record)?;
        assert!(eligible(&data));
        historical::resolve(&data, &c, &mut run, false, now)?;
        let play = run.playback.unwrap();
        assert_eq!(play.historical_fit_until, Some(T));
        assert_eq!(play.covered_windows, 0);
        assert!(play.estimated);
        assert_eq!(play.total_windows, (7 * DAY + END - T) as u64 / 10);
        run.from = T - DAY;
        run.until = T - 600;
        historical::resolve(&data, &c, &mut run, false, now)?;
        assert_eq!(run.playback.unwrap().historical_fit_until, Some(T - 600));
        run.from = T;
        run.until = now;
        historical::resolve(&data, &c, &mut run, false, now)?;
        assert_eq!(run.playback.unwrap().historical_fit_until, None);
        data.index
            .files
            .insert("outcomes.bin".into(), "0".repeat(64));
        assert!(!eligible(&data));
        data.index.files.remove("outcomes.bin");
        data.index.files.insert(name, "b".repeat(64));
        assert!(!eligible(&data));
        run.from = T - DAY;
        assert!(historical::resolve(&data, &c, &mut run, false, now).is_err());
        Ok(())
    }
}
