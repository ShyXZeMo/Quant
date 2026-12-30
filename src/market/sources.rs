//! Selection of markets is separate from provider routing and execution.
//! A custom set is complete, not a set of "extra" exchanges.
use crate::exchange::venue::{MarketGroup, Venue};
use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Historical candle gap policy. Omitted keeps the legacy automatic
/// order. An explicit list is authoritative, including an empty list.
/// Keep the order separate from the unordered sets used for aggregation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct Backfill(Option<Vec<Venue>>);

impl Backfill {
    pub fn from_profile(profile: &serde_json::Value) -> Result<Self> {
        let Some(value) = profile.get("backfill_exchanges") else {
            return Ok(Self::default());
        };
        let venues: Vec<Venue> = serde_json::from_value(value.clone())
            .map_err(|_| anyhow::anyhow!("跨平台补齐须为按优先级排列的交易所列表"))?;
        ensure!(
            venues.iter().copied().collect::<MarketGroup>().len() == venues.len(),
            "跨平台补齐不能重复选择同一交易所"
        );
        Ok(Self(Some(venues)))
    }
    pub fn explicit_fallback(&self) -> bool {
        self.0.as_ref().is_some_and(|venues| !venues.is_empty())
    }
    pub fn automatic(&self) -> bool {
        self.0.is_none()
    }
    pub fn candidates(&self, primary: &str, step: u32) -> Vec<Venue> {
        use Venue::*;
        let defaults: &[Venue] = if step == 10 {
            // The first automatic archive pass handles large gaps quickly.
            // The final pass can fetch older, slower days. Explicit priority
            // uses one full pass in exactly the requested position.
            &[Binance, Okx, Binance]
        } else {
            &[Binance, Okx, Bitget, Gate]
        };
        self.0
            .as_deref()
            .unwrap_or(defaults)
            .iter()
            .copied()
            .filter(|v| v.id() != primary && (step != 10 || matches!(v, Binance | Okx)))
            .collect()
    }
    pub fn allows(&self, primary: &str, step: u32, source: &str) -> bool {
        self.candidates(primary, step)
            .iter()
            .any(|v| v.id() == source)
    }
    /// A constituent must never be counted twice in a price or volume basket.
    pub fn excluding(&self, omit: &MarketGroup) -> Self {
        if omit.is_empty() {
            return self.clone();
        }
        Self(Some(
            self.candidates("", 60)
                .into_iter()
                .filter(|v| !omit.contains(v))
                .collect(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selection {
    Account,
    FollowPrice,
    Custom {
        exchanges: MarketGroup,
    },
    /// Ordered alternatives. Never sort these or add their values together.
    Priority {
        exchanges: Vec<Venue>,
    },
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

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Priority {
    pub price: Vec<Venue>,
    pub volume: Vec<Venue>,
    pub open_interest: Vec<Venue>,
}
impl Priority {
    fn empty(&self) -> bool {
        self.price.is_empty() && self.volume.is_empty() && self.open_interest.is_empty()
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Resolved {
    #[serde(skip_serializing_if = "Priority::empty")]
    pub priority: Priority,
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
            if let Some(Selection::Priority { exchanges }) = channel {
                ensure!(
                    !exchanges.is_empty()
                        && exchanges.len()
                            == exchanges.iter().copied().collect::<MarketGroup>().len(),
                    "{name}按优先级选择时至少指定一家交易所且不能重复"
                );
            }
        }
        Ok(())
    }
    pub fn price_override(&self) -> bool {
        matches!(
            self.price,
            Some(Selection::Custom { .. } | Selection::Priority { .. })
        )
    }
    pub fn custom_bars(&self) -> bool {
        self.price_override()
            || matches!(
                self.volume,
                Some(Selection::Custom { .. } | Selection::Priority { .. } | Selection::Account)
            )
    }
    pub fn custom_interest(&self) -> bool {
        matches!(
            self.open_interest,
            Some(Selection::Custom { .. } | Selection::Priority { .. } | Selection::Account)
        )
    }
    pub fn resolve(&self, account: Venue, signal: Venue) -> Resolved {
        let select =
            |choice: &Option<Selection>, fallback: &MarketGroup, order: &[Venue]| match choice {
                Some(Selection::Custom { exchanges }) => (exchanges.clone(), vec![]),
                Some(Selection::Priority { exchanges }) => {
                    (exchanges.iter().copied().collect(), exchanges.clone())
                }
                Some(Selection::Account) => (MarketGroup::from([account]), vec![]),
                Some(Selection::FollowPrice) | None => (fallback.clone(), order.to_vec()),
            };
        let (price, p) = select(&self.price, &MarketGroup::from([signal]), &[]);
        let (volume, v) = select(&self.volume, &price, &p);
        let (open_interest, oi) = select(&self.open_interest, &price, &p);
        Resolved {
            price,
            volume,
            open_interest,
            priority: Priority {
                price: p,
                volume: v,
                open_interest: oi,
            },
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
    /// For a basket all members are mandatory. For a priority list only
    /// the first healthy member participates. Apply this separately to
    /// the two candle channels, even if they share some venues.
    pub fn choose_bars(&self, unavailable: &MarketGroup) -> Option<Self> {
        let pick = |set: &MarketGroup, order: &[Venue]| {
            if order.is_empty() {
                return set.is_disjoint(unavailable).then(|| set.clone());
            }
            order
                .iter()
                .find(|v| !unavailable.contains(v))
                .map(|v| MarketGroup::from([*v]))
        };
        Some(Self {
            price: pick(&self.price, &self.priority.price)?,
            volume: pick(&self.volume, &self.priority.volume)?,
            open_interest: self.open_interest.clone(),
            ..Default::default()
        })
    }
    pub fn channel_label(set: &MarketGroup, priority: &[Venue]) -> String {
        if priority.is_empty() {
            Self::label(set)
        } else {
            priority
                .iter()
                .map(|v| v.id())
                .collect::<Vec<_>>()
                .join(" → ")
        }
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
    fn priority_preserves_order_and_never_becomes_an_incomplete_basket() -> Result<()> {
        let s: DataSources = serde_json::from_str(
            r#"{"price":{"mode":"priority","exchanges":["binance","gate","okx"]},
            "volume":{"mode":"custom","exchanges":["gate","bitget"]}}"#,
        )?;
        s.validate()?;
        let r = s.resolve(Okx, Gate);
        assert_eq!(r.priority.open_interest, [Binance, Gate, Okx]);
        assert_eq!(
            r.choose_bars(&Default::default()).unwrap().price,
            [Binance].into()
        );
        let v = r.choose_bars(&[Binance].into()).unwrap();
        assert_eq!(v.price, [Gate].into());
        assert_eq!(v.volume, [Gate, Bitget].into());
        assert!(r.choose_bars(&[Bitget].into()).is_none());
        for exchanges in [vec![], vec![Gate, Gate]] {
            let s = DataSources {
                price: Some(Selection::Priority { exchanges }),
                ..Default::default()
            };
            assert!(s.validate().is_err())
        }
        Ok(())
    }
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
