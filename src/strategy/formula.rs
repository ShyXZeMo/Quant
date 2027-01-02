//! Scalar formulas are bound to time frames and state slots before the first event.
use super::{
    Library, Strategy,
    expression::{self, Expr, Math},
};
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy, Debug)]
pub enum Clock {
    Current,
    Previous,
    Clean,
    Higher(usize),
    Sample(usize),
    Reference(usize),
}

pub trait Frames {
    fn value(&self, clock: Clock, slot: usize) -> Option<f64>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Var {
    Price,
    Mark,
    Entry,
    Side,
    Gain,
    Age,
    Net,
    Peak,
    Equity,
    Capacity,
    Principal,
    Leverage,
    LotSize,
    Adds,
    Deviation,
    EventScore,
    EventAge,
    EventCount,
    EventRisk,
    EventConfidence,
    EventSurprise,
    Firm,
    Aligned,
    Adx,
    VolRatio,
    Pullback,
    Room,
    Votes,
    Recent,
    Burst,
    RsiBias,
    AtrPct,
    Direction,
    DirectionScore,
    Trend,
    RegimeScore,
    X,
    ReduceLong,
    ReduceShort,
    ModelScore,
}

impl Var {
    pub(super) fn named(s: &str) -> Result<Self> {
        Ok(match s {
            "PRICE" => Self::Price,
            "MARK" => Self::Mark,
            "ENTRY" => Self::Entry,
            "SIDE" => Self::Side,
            "GAIN" => Self::Gain,
            "AGE" => Self::Age,
            "NET" => Self::Net,
            "PEAK" => Self::Peak,
            "EQUITY" => Self::Equity,
            "CAPACITY" => Self::Capacity,
            "PRINCIPAL" => Self::Principal,
            "LEVERAGE" => Self::Leverage,
            "LOT_SIZE" => Self::LotSize,
            "ADDS" => Self::Adds,
            "DEVIATION" => Self::Deviation,
            "EVENT_SCORE" => Self::EventScore,
            "EVENT_AGE" => Self::EventAge,
            "EVENT_COUNT" => Self::EventCount,
            "EVENT_RISK" => Self::EventRisk,
            "EVENT_CONFIDENCE" => Self::EventConfidence,
            "EVENT_SURPRISE" => Self::EventSurprise,
            "FIRM" => Self::Firm,
            "ALIGNED" => Self::Aligned,
            "ADX" => Self::Adx,
            "VOL_RATIO" => Self::VolRatio,
            "PULLBACK" => Self::Pullback,
            "ROOM" => Self::Room,
            "VOTES" => Self::Votes,
            "RECENT" => Self::Recent,
            "BURST" => Self::Burst,
            "RSI_BIAS" => Self::RsiBias,
            "ATR_PCT" => Self::AtrPct,
            "DIRECTION" => Self::Direction,
            "DIRECTION_SCORE" => Self::DirectionScore,
            "REGIME_SCORE" => Self::RegimeScore,
            "TREND" => Self::Trend,
            "X" => Self::X,
            "MODEL_SCORE" => Self::ModelScore,
            _ => bail!("未知运行变量 {s}，请使用 cur.指标ID 引用指标"),
        })
    }
}

#[derive(Clone, Copy)]
pub struct State([Option<f64>; Var::ModelScore as usize + 1]);
impl Default for State {
    fn default() -> Self {
        Self([None; Var::ModelScore as usize + 1])
    }
}
impl State {
    pub fn set(&mut self, name: Var, value: f64) {
        self.0[name as usize] = value.is_finite().then_some(value);
    }
    pub fn get(&self, name: Var) -> Option<f64> {
        self.0[name as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Signal,
    Filter,
    Sizing,
    Holding,
    Wick,
    Setup,
    Score,
    Model,
}

impl Scope {
    fn permits(self, var: Var) -> bool {
        use Var::*;
        if self == Self::Score {
            return var == X;
        }
        if self == Self::Wick {
            return var == Deviation;
        }
        let setup = matches!(
            var,
            Firm | Aligned
                | Adx
                | VolRatio
                | Pullback
                | Room
                | Votes
                | Recent
                | Burst
                | RsiBias
                | AtrPct
        );
        if self == Self::Setup {
            return setup || var == Side;
        }
        match var {
            Firm | Aligned | Adx | VolRatio | Pullback | Room | Votes | Recent | Burst
            | RsiBias | X => false,
            AtrPct | Direction | DirectionScore | Trend | RegimeScore => self != Self::Model,
            Price | Mark | EventScore | EventAge | EventCount | EventRisk | EventConfidence
            | EventSurprise => true,
            Equity => self != Self::Model,
            ModelScore => self != Self::Model,
            Deviation | ReduceLong | ReduceShort => false,
            Side => matches!(self, Self::Filter | Self::Holding | Self::Sizing),
            Entry | Adds => matches!(self, Self::Holding | Self::Sizing),
            Capacity | Principal | Leverage | LotSize => self == Self::Sizing,
            Gain | Age | Net | Peak => self == Self::Holding,
        }
    }
}

#[derive(Clone)]
pub(super) struct Binder<'a> {
    pub lib: &'a Library,
    pub config: &'a Strategy,
    pub periods: Vec<u32>,
    pub required_secs: usize,
    pub terms: usize,
    pub uses_model: bool,
}

impl Binder<'_> {
    fn bind_name(&mut self, name: &str, scope: Scope) -> Result<Instruction> {
        let Some((clock, id)) = name.split_once('.') else {
            let var = Var::named(name)?;
            ensure!(scope.permits(var), "{scope:?} 不能使用 {name}");
            if scope != Scope::Setup
                && matches!(
                    var,
                    Var::AtrPct
                        | Var::Direction
                        | Var::DirectionScore
                        | Var::RegimeScore
                        | Var::Trend
                )
            {
                let enabled = self.config.scores.as_ref().is_some_and(|s| match var {
                    Var::AtrPct => s.atr.is_some(),
                    Var::Direction | Var::DirectionScore => s.direction.is_some(),
                    Var::Trend | Var::RegimeScore => s.regime.is_some(),
                    _ => false,
                });
                ensure!(enabled, "{name} 缺少对应的评分层，请添加该组件或修改公式");
            }
            if var == Var::ModelScore {
                self.uses_model = true;
                ensure!(self.config.model.is_some(), "model_score 缺少模型");
            }
            if matches!(
                var,
                Var::EventRisk | Var::EventConfidence | Var::EventSurprise
            ) {
                ensure!(
                    self.config
                        .events
                        .as_ref()
                        .is_some_and(|e| e.factors.is_some()),
                    "风险、可信度和预期差需要事件因子规则"
                );
            }
            if matches!(var, Var::EventScore | Var::EventAge | Var::EventCount) {
                ensure!(self.config.events.is_some(), "事件变量缺少事件配置");
            }
            return Ok(Instruction::Variable(var));
        };
        ensure!(scope != Scope::Score, "评分映射仅可使用 x");
        ensure!(scope != Scope::Setup, "多周期条件仅接受已收盘的输入变量");
        let slot = self.lib.slot(id)?;
        let mut period = self.config.period_secs;
        let mut warm = self.lib.warmup_for(slot);
        let clock = match clock {
            "CUR" => {
                ensure!(scope != Scope::Wick, "清洗异常影线不能读取当前指标");
                Clock::Current
            }
            "PREV" => {
                warm += 1;
                Clock::Previous
            }
            "BAR" => Clock::Clean,
            other if other.starts_with("REF_") => {
                ensure!(!self.lib.needs_interest(slot), "联动参照合约没有持仓量时钟");
                let (i, r) = self
                    .config
                    .references
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.id.eq_ignore_ascii_case(&other[4..]))
                    .with_context(|| format!("没有配置联动行情 {other}"))?;
                period = r.interval_secs;
                self.required_secs = self
                    .required_secs
                    .max(warm * period as usize + r.delay_secs as usize);
                Clock::Reference(i)
            }
            other => {
                period = if other == "HOUR" {
                    3600
                } else {
                    let m = other
                        .strip_prefix('M')
                        .context("周期须为 cur、prev、bar、hour 或 m分钟数")?
                        .parse::<u32>()
                        .context("周期格式无效")?;
                    ensure!((1..=10080).contains(&m), "聚合周期超限");
                    m * 60
                };
                let i = self.period(period)?;
                Clock::Higher(i)
            }
        };
        self.required_secs = self.required_secs.max(period as usize * warm);
        Ok(Instruction::Series(clock, slot))
    }

    pub fn period(&mut self, period: u32) -> Result<usize> {
        if let Some(i) = self.periods.iter().position(|p| *p == period) {
            return Ok(i);
        }
        ensure!(self.periods.len() < 8, "额外周期最多 8 个");
        self.periods.push(period);
        Ok(self.periods.len() - 1)
    }
    pub fn formula(&mut self, source: &str, scope: Scope) -> Result<Formula> {
        let mut code = vec![];
        let expr = expression::parse(source)?;
        self.emit(&expr, scope, 0, &mut code)?;
        ensure!(code.len() <= 96, "公式指令过多");
        Ok(Formula(code))
    }

    fn emit(
        &mut self,
        expr: &Expr,
        scope: Scope,
        depth: usize,
        out: &mut Vec<Instruction>,
    ) -> Result<()> {
        ensure!(depth <= 24, "规则层级超限");
        let next = match expr {
            Expr::Number(n) => Instruction::Constant(*n),
            Expr::Name(name) => self.bind_name(name, scope)?,
            Expr::Call(name, args) => {
                let op = Math::named(name)
                    .with_context(|| format!("未知函数 {name}，时序函数应定义在指标中"))?;
                ensure!(
                    op.arity() == args.len(),
                    "{name} 需要 {} 个参数",
                    op.arity()
                );
                for arg in args {
                    self.emit(arg, scope, depth + 1, out)?;
                }
                Instruction::Apply(op)
            }
        };
        out.push(next);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum Instruction {
    Constant(f64),
    Variable(Var),
    Series(Clock, usize),
    Apply(Math),
}

#[derive(Debug)]
pub struct Formula(Vec<Instruction>);
impl Formula {
    pub fn eval(&self, frames: &impl Frames, state: &State) -> Option<f64> {
        let mut stack = [None; 96];
        let mut n = 0;
        for &op in &self.0 {
            let result = match op {
                Instruction::Constant(v) => Some(v),
                Instruction::Variable(var) => state.get(var),
                Instruction::Series(clock, slot) => frames.value(clock, slot),
                Instruction::Apply(op) => {
                    n -= op.arity();
                    op.apply(&stack[n..n + op.arity()])
                }
            };
            stack[n] = result;
            n += 1;
        }
        stack[0]
    }

    pub(super) fn check_percent(&self, max: f64, allow_max: bool) -> Result<()> {
        self.check_value(max, allow_max, "百分比")
    }
    pub(super) fn check_value(&self, max: f64, allow_max: bool, unit: &str) -> Result<()> {
        if self
            .0
            .iter()
            .all(|op| matches!(op, Instruction::Constant(_) | Instruction::Apply(_)))
        {
            struct Empty;
            impl Frames for Empty {
                fn value(&self, _: Clock, _: usize) -> Option<f64> {
                    None
                }
            }
            let v = self
                .eval(&Empty, &State::default())
                .with_context(|| format!("常量{unit}无效"))?;
            ensure!(
                v > 0. && (v < max || allow_max && v == max),
                "{unit}越界 {v}"
            );
        }
        Ok(())
    }
}
