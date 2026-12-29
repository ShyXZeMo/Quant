//! Selection of markets is separate from provider routing and execution.
//! A custom set is complete, not a set of "extra" exchanges.
use crate::exchange::venue::{MarketGroup, Venue};
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selection {
    Account,
    FollowPrice,
    Custom { exchanges: MarketGroup },
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DataSources {
    /// Signal OHLC. Defaults to the execution market. A basket uses the mean of synchronized OHLC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<Selection>,
    /// Base-asset volume. Follows the price basket unless explicitly set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<Selection>,
    /// Single-sided base-asset open interest, summed on the same 5m close.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_interest: Option<Selection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resolved {
    pub price: MarketGroup,
    pub volume: MarketGroup,
    pub open_interest: MarketGroup,
}

impl DataSources {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !matches!(self.price, Some(Selection::FollowPrice)),
            "价格行情不能跟随自身"
        );
        for (name, channel) in [
            ("信号价格", &self.price),
            ("成交量", &self.volume),
            ("持仓量", &self.open_interest),
        ] {
            if let Some(Selection::Custom { exchanges }) = channel {
                ensure!(!exchanges.is_empty(), "自定义{name}请至少选择一家交易所");
            }
        }
        Ok(())
    }
    pub fn price_override(&self) -> bool {
        matches!(self.price, Some(Selection::Custom { .. }))
    }
    pub fn custom_bars(&self) -> bool {
        self.price_override()
            || matches!(
                self.volume,
                Some(Selection::Custom { .. } | Selection::Account)
            )
    }
    pub fn custom_interest(&self) -> bool {
        matches!(
            self.open_interest,
            Some(Selection::Custom { .. } | Selection::Account)
        )
    }
    pub fn resolve(&self, account: Venue, signal: Venue) -> Resolved {
        let select = |choice: &Option<Selection>, fallback: &MarketGroup| match choice {
            Some(Selection::Custom { exchanges }) => exchanges.clone(),
            Some(Selection::Account) => MarketGroup::from([account]),
            Some(Selection::FollowPrice) | None => fallback.clone(),
        };
        let price = select(&self.price, &MarketGroup::from([signal]));
        Resolved {
            volume: select(&self.volume, &price),
            open_interest: select(&self.open_interest, &price),
            price,
        }
    }
}
impl Resolved {
    /// Single compatibility boundary for v0.4 snapshots and their additive list.
    pub fn from_input(
        sources: Option<&DataSources>,
        account: Venue,
        signal: Venue,
        legacy: &MarketGroup,
    ) -> Result<Self> {
        if let Some(selection) = sources {
            selection.validate()?;
            ensure!(legacy.is_empty(), "不能同时传入独立数据源和旧版附加交易所");
            return Ok(selection.resolve(account, signal));
        }
        let mut result = DataSources::default().resolve(account, signal);
        result.open_interest.extend(legacy);
        Ok(result)
    }
    pub fn candles(&self) -> MarketGroup {
        self.price.union(&self.volume).copied().collect()
    }
    pub fn changes_bars(&self, primary: Venue) -> bool {
        self.price != MarketGroup::from([primary]) || self.volume != self.price
    }
    pub fn label(set: &MarketGroup) -> String {
        set.iter().map(|v| v.id()).collect::<Vec<_>>().join(" + ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Venue::*;
    #[test]
    fn every_nonempty_set_is_exact_for_every_account() -> Result<()> {
        let exchanges = [Gate, Binance, Bitget, Okx];
        for mask in 1..16 {
            let picks: MarketGroup = exchanges
                .into_iter()
                .enumerate()
                .filter_map(|(i, x)| (mask & (1 << i) != 0).then_some(x))
                .collect();
            let plan = DataSources {
                price: Some(Selection::Custom {
                    exchanges: picks.clone(),
                }),
                volume: Some(Selection::Custom {
                    exchanges: [Gate, Okx].into(),
                }),
                open_interest: Some(Selection::Custom {
                    exchanges: picks.clone(),
                }),
            };
            for account in exchanges {
                let actual =
                    Resolved::from_input(Some(&plan), account, account, &Default::default())?;
                assert_eq!(actual.price, picks);
                assert_eq!(actual.open_interest, picks);
                assert_eq!(actual.volume, MarketGroup::from([Gate, Okx]));
            }
        }
        Ok(())
    }
    #[test]
    fn follow_and_legacy_do_not_mutate_custom_sets() -> Result<()> {
        let spec: DataSources = serde_json::from_str(
            r#"{"open_interest":{"mode":"custom","exchanges":["binance","binance"]}}"#,
        )?;
        assert_eq!(
            spec.resolve(Gate, Gate).open_interest,
            MarketGroup::from([Binance])
        );
        let old = Resolved::from_input(None, Gate, Gate, &MarketGroup::from([Binance]))?;
        assert_eq!(old.open_interest, MarketGroup::from([Gate, Binance]));
        assert!(
            Resolved::from_input(Some(&spec), Gate, Gate, &MarketGroup::from([Binance])).is_err()
        );
        assert!(
            serde_json::from_str::<DataSources>(
                r#"{"price":{"mode":"custom","exchanges":["fake"]}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<DataSources>(
                r#"{"open_interest":{"mode":"custom","exchanges":[]}}"#
            )?
            .validate()
            .is_err()
        );
        let prices = DataSources {
            price: Some(Selection::Custom {
                exchanges: [Binance, Okx].into(),
            }),
            ..Default::default()
        };
        let picked = prices.resolve(Gate, Gate);
        assert_eq!(picked.volume, picked.price);
        assert_eq!(picked.open_interest, picked.price);
        assert!(!picked.open_interest.contains(&Gate));
        Ok(())
    }
}
