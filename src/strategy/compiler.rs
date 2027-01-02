//! Pure compilation and validation. Execution never looks up a strategy by ID.
use super::{
    Formula, Frames, Library, State, Var,
    conditions::Conditions,
    formula::{Binder, Scope},
    schema::*,
};
use crate::domain::{valid_id, valid_name};
use anyhow::{Context, Result, ensure};
use serde::Serialize;

/// Typed diagnostic context lets the script compiler point to the correct
/// declaration without matching translated validation messages.
#[derive(Debug)]
pub(super) struct RuleField(pub &'static str, pub &'static str);
impl std::fmt::Display for RuleField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}

#[derive(Debug)]
pub struct Plan {
    pub strategy: Strategy,
    pub(crate) components: Option<crate::learning::Bound>,
    pub library: Library,
    pub periods: Vec<u32>,
    pub warmup_secs: usize,
    pub market: Conditions,
    pub entries: [Conditions; 2],
    pub exits: [Conditions; 2],
    pub stop: [Option<Formula>; 2],
    pub take: [Option<Formula>; 2],
    pub trailing: Option<(Formula, Formula)>,
    pub tighten: Vec<(Formula, Formula)>,
    pub reductions: Vec<(Formula, f64)>,
    pub wick: Option<Formula>,
    pub size: Option<Formula>,
    pub setup: Option<[Formula; 3]>,
    pub scores: Option<super::ScorePlan>,
    features: Vec<(Formula, f64)>,
}

#[derive(Debug, Serialize)]
pub struct Inspection {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_interest_delays: Vec<u32>,
    pub nodes: usize,
    pub indicators: usize,
    pub warmup_bars: usize,
    pub warmup_secs: usize,
    pub extra_periods: Vec<u32>,
}

impl Model {
    /// Validate a standalone snapshot before it is bound to one strategy's indicators.
    pub fn validate(&self) -> Result<()> {
        self.validate_parameters()?;
        for feature in &self.features {
            super::expression::parse(&feature.formula).context("模型特征公式无效")?;
        }
        Ok(())
    }

    fn validate_parameters(&self) -> Result<()> {
        ensure!(
            valid_id(&self.id)
                && valid_id(&self.version)
                && self.trained_until >= 0
                && self.bias.abs() <= 1e8,
            "模型标识、版本、训练截止或偏置无效"
        );
        ensure!(
            (1..=64).contains(&self.features.len()),
            "模型需要 1–64 个特征"
        );
        for feature in &self.features {
            ensure!(feature.weight.abs() <= 1e8, "模型权重越界");
        }
        Ok(())
    }
}

impl Plan {
    pub fn inspect(&self) -> Inspection {
        Inspection {
            open_interest_delays: self.library.interest_delays().collect(),
            nodes: self.library.len(),
            indicators: self.strategy.indicators.len(),
            warmup_bars: self
                .warmup_secs
                .div_ceil(self.strategy.period_secs as usize),
            warmup_secs: self.warmup_secs,
            extra_periods: self.periods.clone(),
        }
    }

    pub fn compile(s: &Strategy) -> Result<Self> {
        ensure!(
            s.calibrated.is_none(),
            "校准归档只支持专用行情回测，不能作为实时指令运行"
        );
        validate(s)?;
        let library = Library::compile(&s.indicators)?;
        let mut b = Binder {
            lib: &library,
            config: s,
            periods: vec![],
            terms: 0,
            uses_model: false,
            required_secs: s.warmup.max(s.clean_warmup).max(library.warmup())
                * s.period_secs as usize,
        };
        let g = &s.groups;
        let market = Conditions::bind(&mut b, &g.market, Scope::Filter, 1)
            .context(RuleField("market", "市场过滤"))?;
        let entries = [
            Conditions::bind(&mut b, &g.long, Scope::Signal, 1)
                .context(RuleField("long", "做多"))?,
            Conditions::bind(&mut b, &g.short, Scope::Signal, 1)
                .context(RuleField("short", "做空"))?,
        ];
        let exits = [
            Conditions::bind(&mut b, &g.exit_long, Scope::Holding, 1)
                .context(RuleField("exit_long", "多仓退出"))?,
            Conditions::bind(&mut b, &g.exit_short, Scope::Holding, 1)
                .context(RuleField("exit_short", "空仓退出"))?,
        ];

        let r = &s.risk;
        let mut percent = |src: &Option<String>| -> Result<Option<Formula>> {
            src.as_deref()
                .map(|src| {
                    let f = b.formula(src, Scope::Sizing)?;
                    f.check_percent(100., false)?;
                    Ok(f)
                })
                .transpose()
        };
        let stop = [
            percent(&r.stop_long).context(RuleField("stop_long", "多仓止损"))?,
            percent(&r.stop_short).context(RuleField("stop_short", "空仓止损"))?,
        ];
        let take = [
            percent(&r.take_long).context(RuleField("take_long", "多仓止盈"))?,
            percent(&r.take_short).context(RuleField("take_short", "空仓止盈"))?,
        ];
        let size = if let Sizing::Expression { expression }
        | Sizing::Principal { expression }
        | Sizing::Equity { expression }
        | Sizing::LotFormula { expression }
        | Sizing::NotionalFormula { expression } = &s.sizing
        {
            let f = b
                .formula(expression, Scope::Sizing)
                .context(RuleField("size", "仓位公式"))?;
            match s.sizing {
                Sizing::LotFormula { .. } => f.check_value(1e12, true, "张数"),
                Sizing::NotionalFormula { .. } => f.check_value(1e12, true, "名义金额"),
                _ => f.check_percent(100., true),
            }
            .context(RuleField("size", "仓位公式"))?;
            Some(f)
        } else {
            None
        };
        let trailing = if let Some(t) = &r.trailing {
            let a = b
                .formula(&t.activation, Scope::Holding)
                .context(RuleField("activation", "移动止盈启动"))?;
            let g = b
                .formula(&t.giveback, Scope::Holding)
                .context(RuleField("giveback", "移动止盈回撤"))?;
            a.check_percent(100., false)
                .context(RuleField("activation", "移动止盈启动"))?;
            g.check_percent(100., false)
                .context(RuleField("giveback", "移动止盈回撤"))?;
            Some((a, g))
        } else {
            None
        };
        let wick = r
            .wick
            .as_deref()
            .map(|v| {
                b.formula(v, Scope::Wick)
                    .context(RuleField("wick", "影线过滤"))
            })
            .transpose()?;
        let mut tighten = vec![];
        for stage in &r.tighten {
            tighten.push((
                b.formula(&stage.when, Scope::Holding)?,
                b.formula(&stage.limit, Scope::Holding)?,
            ));
        }
        let mut reductions = vec![];
        for stage in &s.stages.reductions {
            reductions.push((b.formula(&stage.when, Scope::Holding)?, stage.pct));
        }
        let mut features = vec![];
        if let Some(m) = &s.model {
            m.validate_parameters()?;
            // Validate an attached snapshot even when the user has not wired
            // it to a rule yet, without expanding that strategy's warmup period.
            let mut bound = b.clone();
            for f in &m.features {
                let formula = bound.formula(&f.formula, Scope::Model)?;
                if b.uses_model {
                    features.push((formula, f.weight));
                }
            }
            if b.uses_model {
                b = bound;
            }
        }
        let setup = if let Some(c) = &s.execution {
            c.compile(&mut b)?
        } else {
            None
        };
        let scores = s
            .scores
            .as_ref()
            .map(|cfg| cfg.compile(&mut b))
            .transpose()?;
        let periods = b.periods;
        let seeded_secs = b.required_secs + library.quota_history_secs();
        let warmup_secs = s.references.iter().fold(seeded_secs, |n, r| {
            n.max(r.min_bars as usize * r.interval_secs as usize + r.delay_secs as usize)
        });
        let warmup_secs = if let Some(a) = &s.stages.adaptive {
            a.validate(s)?;
            warmup_secs.max(30 * s.period_secs as usize).max(
                if a.filter == super::DirectionFilter::Basis {
                    96 * 3600
                } else if a.linked() {
                    49 * 300
                } else {
                    0
                },
            )
        } else {
            warmup_secs
        };
        let components = s
            .stages
            .components
            .as_deref()
            .map(|c| c.bind(s))
            .transpose()?;
        let warmup_secs = if components.is_some() {
            warmup_secs.max(97 * s.period_secs as usize).max(49 * 300)
        } else {
            warmup_secs
        };
        Ok(Self {
            components,
            strategy: s.clone(),
            library,
            periods,
            warmup_secs,
            market,
            entries,
            exits,
            stop,
            take,
            trailing,
            tighten,
            reductions,
            wick,
            size,
            features,
            scores,
            setup,
        })
    }

    pub fn validate_interval(&self, interval: u32) -> Result<()> {
        if self.strategy.stages.adaptive.is_some() || self.components.is_some() {
            ensure!(
                interval > 0 && 300u32.is_multiple_of(interval),
                "联动分仓采样周期须能整除 5 分钟"
            );
        }
        ensure!(
            interval > 0
                && self.strategy.period_secs.is_multiple_of(interval)
                && self.periods.iter().all(|p| p.is_multiple_of(interval)),
            "采样间隔须整除主周期及所有引用周期"
        );
        if self
            .strategy
            .execution
            .as_ref()
            .is_some_and(|r| r.setup.is_some() || r.confirmation.is_some())
        {
            ensure!(
                60u32.is_multiple_of(interval),
                "多周期确认需要一分钟或更细的连续行情"
            );
        }
        // Equal widths are valid. Ordered prints may still drive the
        // forming period, and candle-only replay can evaluate its close.
        // The divisibility checks above protect actual indicator boundaries.
        Ok(())
    }

    pub fn uses_model(&self) -> bool {
        !self.features.is_empty()
    }

    pub fn infer(&self, frames: &impl Frames, state: &mut State, visible: i64) -> Option<f64> {
        if !self.uses_model() {
            return None;
        }
        let model = self.strategy.model.as_ref()?;
        if model.trained_until >= visible {
            return None;
        }
        let mut score = model.bias;
        for (f, w) in &self.features {
            score += f.eval(frames, state)? * w;
        }
        if !score.is_finite() {
            return None;
        }
        if model.logistic {
            score = 1. / (1. + (-score).exp());
        }
        state.set(Var::ModelScore, score);
        Some(score)
    }
}

fn validate(s: &Strategy) -> Result<()> {
    ensure!(s.format == STRATEGY_FORMAT, "未知策略格式 {}", s.format);
    ensure!(
        valid_id(&s.id) && valid_name(&s.name) && valid_id(&s.symbol),
        "策略标识、名称或合约无效"
    );
    ensure!((1..=604800).contains(&s.period_secs), "主周期超限");
    ensure!(
        s.warmup <= 5000 && s.clean_warmup <= 5000,
        "预热上限 5000 根"
    );
    ensure!((1..=1000).contains(&s.confirm_samples), "信号确认次数超限");
    ensure!(
        !s.groups.long.rows.is_empty() || !s.groups.short.rows.is_empty(),
        "至少配置一项多空信号"
    );
    ensure!((1..=200).contains(&s.leverage), "杠杆必须介于 1 和 200");
    ensure!(s.references.len() <= 6, "联动行情最多 6 个来源");
    for (i, r) in s.references.iter().enumerate() {
        ensure!(
            valid_id(&r.id)
                && !r.id.contains('-')
                && r.id.len() <= 24
                && s.references[..i]
                    .iter()
                    .all(|other| !other.id.eq_ignore_ascii_case(&r.id)),
            "联动行情标识须唯一，只能使用数字、字母及下划线"
        );
        ensure!(
            (1..=604800).contains(&r.interval_secs)
                && (1..=5000).contains(&r.min_bars)
                && r.delay_secs <= r.max_age_secs
                && (1..=2592000).contains(&r.max_age_secs),
            "联动行情 {} 的周期、延迟、样本数或有效期无效",
            r.id
        );
    }
    if let Some(p) = &s.risk.performance {
        ensure!(
            (1..=1000).contains(&p.decay_window) && (1..=1000).contains(&p.loss_streak),
            "绩效窗口须在 1 至 1000 笔内"
        );
        ensure!(
            [p.daily_loss_fraction, p.drawdown_fraction]
                .iter()
                .all(|v| *v > 0. && *v <= 1.),
            "日亏与回撤阈值须在 0 到 1 之间"
        );
    }
    let pct = |v: f64| v > 0. && v <= 100.;
    ensure!(
        match &s.sizing {
            Sizing::Fixed { notional_usdt } => *notional_usdt > 0. && *notional_usdt <= 1e12,
            Sizing::Lots { lots } => (1..=1_000_000_000_000).contains(lots),
            Sizing::Ratio { pct: p } | Sizing::Margin { pct: p } => pct(*p),
            Sizing::Expression { .. }
            | Sizing::Principal { .. }
            | Sizing::Equity { .. }
            | Sizing::LotFormula { .. }
            | Sizing::NotionalFormula { .. } => true,
            Sizing::Loss { max_loss_pct } => pct(*max_loss_pct),
            Sizing::Kelly {
                fraction,
                win_rate_pct,
                reward_risk,
            } =>
                *fraction > 0.
                    && *fraction <= 1.
                    && (0.0..=100.).contains(win_rate_pct)
                    && (0.1..=20.).contains(reward_risk),
            Sizing::Settled {
                fraction,
                min_trades,
            }
            | Sizing::Historical {
                fraction,
                min_trades,
            } => *fraction > 0. && *fraction <= 1. && (20..=10_000).contains(min_trades),
        },
        "仓位算法参数越界"
    );
    let risk = &s.risk;
    ensure!(
        risk.max_notional_usdt
            .is_none_or(|n| (1e-8..=1e12).contains(&n)),
        "名义金额上限无效"
    );
    ensure!(
        risk.long_share_pct
            .is_none_or(|p| s.hedge && (1.0..=99.0).contains(&p)),
        "独立多空预算需要双向持仓，多仓占比 1 至 99"
    );
    if matches!(
        s.sizing,
        Sizing::Loss { .. } | Sizing::Settled { .. } | Sizing::Historical { .. }
    ) {
        ensure!(
            (s.groups.long.rows.is_empty() || risk.stop_long.is_some())
                && (s.groups.short.rows.is_empty() || risk.stop_short.is_some()),
            "亏损预算与历史凯利需要止损"
        );
    }
    ensure!(
        risk.tighten.len() <= 12
            && risk.breakeven_pct.is_none_or(pct)
            && risk.trailing_points_pct.is_none_or(pct)
            && (risk.trailing_points_pct.is_none() || risk.trailing.is_none())
            && risk.daily_loss_pct.is_none_or(pct)
            && risk.loss_limit.is_none_or(|n| n > 0)
            && risk.max_holding_secs.is_none_or(|n| n > 0),
        "风控限制无效"
    );
    let stages = &s.stages;
    ensure!(
        pct(stages.pilot_pct)
            && stages.reserve_risk_usdt.is_none_or(|n| n > 0.
                && n <= 1e12
                && stages.max_adds <= 1 + u16::from(stages.deep_pullback_pct.is_some())
                && (stages.max_adds == 0
                    || (stages.pilot_pct < 100. && stages.pullback_pct.is_some()))
                && s.risk.stop_long.is_some()
                && s.risk.stop_short.is_some())
            && stages.max_adds <= 20
            && stages.reductions.len() <= 12
            && stages.reductions.iter().all(|r| pct(r.pct))
            && stages.pullback_pct.is_none_or(pct)
            && stages.deep_pullback_pct.is_none_or(|deep| pct(deep)
                && stages.max_adds == 2
                && stages.reserve_risk_usdt.is_some()
                && stages.add_delay_secs > 0
                && stages.pullback_pct.is_some_and(|first| deep > first)),
        "分仓参数越界"
    );
    ensure!(
        stages.max_adds > 0
            || ((stages.pilot_pct == 100. || stages.reserve_risk_usdt.is_some())
                && stages.pullback_pct.is_none()
                && stages.add_delay_secs == 0),
        "已配置分批或回踩但未启用追加"
    );
    if let Some(policy) = &s.events {
        if let Some(tape) = &policy.factors {
            tape.validate()?;
            ensure!(
                !policy.require_fresh && policy.freeze_secs == 0,
                "事件因子须使用自身的覆盖区间与暂停阈值"
            );
        }
        ensure!(
            policy.sources.len() <= 32
                && policy.sources.iter().all(|s| valid_name(s))
                && policy.max_age_secs > 0
                && policy.freeze_secs <= policy.max_age_secs,
            "事件来源和时效无效"
        );
    }
    Ok(())
}
