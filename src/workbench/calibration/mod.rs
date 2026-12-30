//! Compile the same factor/score profile for finer execution. No profile ID,
//! interpreter, precomputed signal file or broker credential is an input.
mod archive;
mod dataset;
pub(super) mod feed;
mod historical;
mod history_model;
pub(crate) mod provision;
mod resample;
mod update;
pub(crate) use update::directions;
pub(crate) use update::online;
pub use update::synchronize;
pub(crate) use update::{status, worker};
mod home;
mod stream;
pub(crate) mod tape;
use super::replay::{Research, Settings, input_stamp, readable};
use crate::{
    domain::{decode, valid_id},
    learning::{
        Components,
        book::Reference,
        release::{Distribution, Extension},
        runner::Recipe,
    },
    storage::Store,
    strategy::{
        Plan,
        layers::{self, Profile},
    },
};
use anyhow::{Context, Result, ensure};
pub use archive::offline;
pub(crate) use archive::prepare;
pub(crate) use home::{attach, library};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Projection {
    pub dataset: String,
    #[serde(default)]
    pub auto_update: bool,
    pub sample_closes: bool,
    pub max_open_delay_secs: u32,
    pub training_rules: Option<Vec<crate::strategy::program::Rule>>,
    pub reference: Reference,
    pub price_buffer_bps: f64,
    pub extension: Option<Extension>,
    pub context: layers::Market,
    pub allocation: layers::Allocation,
    pub costs: layers::Costs,
    pub risk: layers::Limits,
    pub protection: layers::Protection,
    pub entry_rules: Vec<layers::Rule>,
    pub pullback_rules: Vec<layers::Rule>,
}

pub struct Compiled {
    pub plan: Plan,
    pub profile: Profile,
    pub recipe: Recipe,
    pub auto_update: bool,
    pub dataset: String,
    backfill: crate::market::sources::Backfill,
    // Set only on a public job's private copy, never on the original archive.
    pub(in crate::workbench) inputs: Option<crate::market::sources::Resolved>,
}
impl Compiled {
    fn select_inputs(&mut self, run: &Research) -> Result<()> {
        if let Some(plan) = &run.data_sources {
            plan.validate()?;
            ensure!(
                !plan.custom_interest() || self.plan.library.uses_open_interest(),
                "该策略没有使用持仓量"
            );
            self.inputs = Some(run.selected()?);
        } else if self.plan.library.uses_open_interest() {
            self.inputs = Some(run.selected()?);
        }
        Ok(())
    }
}

pub fn selected(p: &Value) -> bool {
    p.get("projection").is_some()
}

pub fn compile(p: &Value) -> Result<Compiled> {
    ensure!(
        !super::calibrated::selected(p),
        "不能同时使用历史指令与自动生成信号"
    );
    let mut base = p.clone();
    let fields = base.as_object_mut().context("无效策略对象")?;
    let selected: Projection = decode(&serde_json::to_vec(
        &fields.remove("projection").context("缺少精细撮合参数")?,
    )?)?;
    let c: Components = decode(&serde_json::to_vec(
        &fields.remove("components").context("缺少策略组件")?,
    )?)?;
    ensure!(valid_id(&selected.dataset), "数据源 ID 无效");
    ensure!(
        base.get("execution_modules").is_none(),
        "精细撮合与现有分仓路由不能重复启用"
    );
    let market = selected.context;
    let (plan, _) = super::profile::compile(&base, &market.contract, &Settings::default())?;
    let s = &plan.strategy;
    ensure!(
        s.execution.is_none() && s.first && s.confirm_samples == 1,
        "持仓参照要求每周期首次信号。分段确认请在确认阶段配置"
    );
    ensure!(s.leverage == market.leverage, "策略和撮合杠杆不一致");
    let mut inputs = vec!["warning", "volatility", "growth", "adx"];
    if c.price.is_some() {
        inputs.push("score");
    }
    if c.screen.direction.is_some() {
        inputs.push("rank");
    }
    if c.screen.basis.is_some() {
        inputs.push("percentile");
    }
    let recipe = Recipe {
        screen: c.screen,
        confirmation: c.confirmation,
        price: c.price,
        recovery: c.recovery,
        reference: selected.reference,
        training_rules: selected.training_rules,
        sample_closes: selected.sample_closes,
        max_open_delay_secs: selected.max_open_delay_secs,
        distribution: Distribution {
            price_buffer_bps: selected.price_buffer_bps,
            sizing: c.sizing,
            memory: c.memory,
            protection: c.protection,
            ladder: c.ladder,
            extension: selected.extension,
        },
    };
    let step = i64::from(market.interval);
    plan.validate_interval(market.interval)?;
    recipe.compile(&plan, market.lot_size, market.tick_size, step)?;
    // Only used for structural validation. Actual timestamps and content
    // hashes come from the validated market snapshot in the research worker.
    let source = layers::Source {
        archive: "0".repeat(64),
        start: step,
        until: step * 2,
        inputs: inputs.into_iter().map(String::from).collect(),
    };
    let profile = Profile {
        id: s.id.clone(),
        name: s.name.clone(),
        execution_modules: layers::Policy {
            hedge: s.hedge,
            context: market,
            calibrated: source,
            allocation: selected.allocation,
            costs: selected.costs,
            risk: selected.risk,
            protection: selected.protection,
            entry_rules: selected.entry_rules,
            pullback_rules: selected.pullback_rules,
        },
    };
    profile.validate()?;
    Ok(Compiled {
        backfill: crate::market::sources::Backfill::from_profile(p)?,
        inputs: None,
        plan,
        profile,
        recipe,
        dataset: selected.dataset,
        auto_update: selected.auto_update,
    })
}

/// Resolve the immutable data version before computing the normal request key.
pub(super) async fn resolve(
    db: &Store,
    ws: &str,
    mut program: Compiled,
    run: &mut Research,
    all: bool,
    snapshot: bool,
    now: i64,
) -> Result<()> {
    let cfg = &program.profile.execution_modules;
    ensure!(
        run.symbol == cfg.context.contract
            && (run.exchange == cfg.context.venue
                || run
                    .signal_source
                    .and_then(super::replay::SignalSource::venue)
                    == Some(run.exchange.as_str()))
            && (run.sample_seconds == cfg.context.interval
                || crate::market::policy::SAMPLES.contains(&run.sample_seconds)),
        "此归档的合约或平台不匹配，请选取可用行情"
    );
    let data = dataset::Bundle::workspace(&home::root(db, ws)?, &program)?;
    let index = &data.index;
    ensure!(
        !run.rolling_snapshot,
        "逐笔归档按已核验的时间段回放，模型更新独立于报告"
    );
    super::calibrated::overrides(&mut program.profile, &run.research_settings)?;
    program.profile.validate()?;
    // Public training and the original bootstrap tape are separate
    // choices. Old private bundles keep their immutable archive default.
    if run.signal_source.is_none()
        && !snapshot
        && (history_model::eligible(&data) || run.data_sources.is_some())
    {
        run.signal_source = Some(
            run.exchange
                .parse::<crate::exchange::venue::Venue>()?
                .into(),
        );
    }
    if run.signal_source.is_some() {
        program.select_inputs(run)?;
        if all {
            run.from = historical::earliest(&data, &program, &run.exchange, now).await?;
        }
        return historical::resolve(&data, &program, run, all, now);
    }
    if all {
        run.from = index.start;
        run.until = run.until.min(index.until).min(now) / i64::from(index.interval)
            * i64::from(index.interval);
        run.start = input_stamp(run.from)?;
        run.end = input_stamp(run.until)?;
    }
    ensure!(
        run.from >= index.start
            && run.until <= index.until
            && run.from < run.until
            && run.from % i64::from(index.interval) == 0
            && run.until % i64::from(index.interval) == 0,
        "可核验的撮合行情为 {} 至 {}，请选择范围内已收盘的时段或全部历史",
        readable(index.start),
        readable(index.until)
    );
    resample::describe(&data, Some(&program), run)?;
    run.source = format!("derived-{}", data.hash);
    Ok(())
}

/// A research batch uses its common closed interval. Coverage cannot be
/// copied from an individual candidate's longer source.
pub(crate) fn resize(db: &Store, ws: &str, run: &mut Research) -> Result<()> {
    let Some(playback) = run.playback else {
        return Ok(());
    };
    ensure!(
        run.from % i64::from(run.sample_seconds) == 0
            && run.until % i64::from(run.sample_seconds) == 0,
        "共同区间与回测采样周期不匹配"
    );
    if let Some(id) = run.trade_archive() {
        let (data, _) = tape::open(&home::root(db, ws)?, id)?;
        resample::describe(&data, None, run)
    } else if selected(&run.profile) && run.signal_source.is_none() {
        let c = compile(&run.profile)?;
        let data = dataset::Bundle::workspace(&home::root(db, ws)?, &c)?;
        ensure!(
            run.source == format!("derived-{}", data.hash)
                && run.from >= data.index.start
                && run.until <= data.index.until,
            "行情或模型已更改，请重新选择共同区间"
        );
        resample::describe(&data, Some(&c), run)
    } else {
        let mut next = crate::market::policy::Playback::bars(
            run.runtime,
            playback.requested_seconds,
            run.sample_seconds,
            run.until - run.from,
        );
        next.marks = playback
            .marks
            .and_then(|plan| plan.clipped(run.from, run.until));
        next.historical_fit_until = playback
            .historical_fit_until
            .map(|at| at.min(run.until))
            .filter(|at| *at > run.from);
        run.playback = Some(next);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
