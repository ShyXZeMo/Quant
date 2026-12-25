//! Component contracts shared by the ordinary strategy editor and compiler.
//! A model has no trading authority. Its output is consumed by explicit rules.
use super::{
    Direction,
    release::{Distribution, Ladder},
    runner::RiskModel,
    screen::{Confirmation, Filter, Screen},
};
use crate::strategy::{
    Strategy,
    program::{Program, Rule},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PriceModel {
    Rolling {
        calibration: Direction,
    },
    Ensemble {
        delay_secs: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calibration: Option<super::Window>,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Components {
    pub screen: Screen,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Confirmation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<PriceModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RiskModel>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sizing: Vec<Rule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ladder: Option<Ladder>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protection: Vec<Rule>,
}

#[derive(Debug)]
pub(crate) struct Bound {
    pub filter: Filter,
    pub sizing: Program,
    pub protection: Program,
}

impl Components {
    pub(crate) fn bind(&self, strategy: &Strategy) -> Result<Bound> {
        let period = strategy.period_secs;
        ensure!(
            period >= 60 && period.is_multiple_of(60),
            "校准组件需要至少 1 分钟的整分钟主周期"
        );
        if let Some(reference) = &self.screen.reference
            && let Some(a) = &strategy.stages.adaptive
            && a.linked()
        {
            ensure!(
                *reference == a.reference,
                "策略各阶段必须使用同一个参照合约"
            );
        }
        if let Some(cfg) = &self.confirmation {
            cfg.validate()?;
        }
        if let Some(price) = &self.price {
            match price {
                PriceModel::Rolling { calibration } => calibration.validate()?,
                PriceModel::Ensemble { .. } => {
                    anyhow::bail!("组合价格模型需要选择匹配的行情与模型数据源")
                }
            }
        }
        if let Some(cfg) = &self.recovery {
            cfg.validate()?;
        }
        let rules = Distribution {
            sizing: self.sizing.clone(),
            memory: self.memory.clone(),
            protection: self.protection.clone(),
            ladder: self.ladder.clone(),
            ..Default::default()
        };
        let (sizing, protection) =
            rules.programs(self.price.is_some(), self.recovery.is_some(), &self.screen)?;
        Ok(Bound {
            filter: self.screen.compile(&strategy.symbol)?,
            sizing,
            protection,
        })
    }
}
