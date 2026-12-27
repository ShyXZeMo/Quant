//! Clock and simulated execution are immutable job inputs. They do not
//! change a strategy, the aggregation interval or the venue of an order.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const SAMPLES: [u32; 6] = [1, 5, 10, 30, 60, 300];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Evaluation {
    /// Retain the original clock when reading an older job.
    #[default]
    Auto,
    Close,
    Trade,
    #[serde(rename = "20ms")]
    Ms20,
    #[serde(rename = "200ms")]
    Ms200,
}

impl Evaluation {
    pub fn milliseconds(self) -> Option<u32> {
        match self {
            Self::Trade => Some(0),
            Self::Ms20 => Some(20),
            Self::Ms200 => Some(200),
            Self::Auto | Self::Close => None,
        }
    }
    pub fn intrabar(self) -> bool {
        self.milliseconds().is_some()
    }
}

/// A price model for replay/paper only. There is deliberately no request
/// value that could substitute a simulated fill for an exchange receipt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Matching {
    #[default]
    Auto,
    Bars,
    Trades,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Runtime {
    pub evaluation: Evaluation,
    pub matching: Matching,
}

impl Runtime {
    pub fn resolve(self, evaluation: Evaluation, matching: Matching) -> Self {
        Self {
            evaluation: if self.evaluation == Evaluation::Auto {
                evaluation
            } else {
                self.evaluation
            },
            matching: if self.matching == Matching::Auto {
                matching
            } else {
                self.matching
            },
        }
    }
}

/// Rate limit evaluations only. Every trade still contributes to the
/// forming candle and is visible to the matcher in exchange sequence.
/// Repeated exchange timestamps are valid for distinct ordered trades.
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Trigger {
    last: Option<i64>,
}
impl Trigger {
    pub fn due(&mut self, evaluation: Evaluation, ms: i64) -> bool {
        let Some(spacing) = evaluation.milliseconds() else {
            return false;
        };
        if self.last.is_some_and(|last| ms < last + i64::from(spacing)) {
            return false;
        }
        self.last = Some(ms);
        true
    }
}

/// Exact transitions between completed mark-price series. Earlier closes
/// remain visible until the next observation; no later close is backdated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkClock {
    /// Exclusive end of each older series, longest to shortest. Absent
    /// on earlier reports, whose serialized identity must stay stable.
    #[serde(default, skip_serializing_if = "no_older_marks")]
    pub older: [Option<i64>; 4],
    pub five_until: Option<i64>,
    pub minute_until: Option<i64>,
}

fn no_older_marks(times: &[Option<i64>; 4]) -> bool {
    times.iter().all(Option::is_none)
}

impl MarkClock {
    pub(crate) const OLDER: [u32; 4] = [14400, 3600, 1800, 900];

    pub(crate) fn periods(self) -> impl Iterator<Item = (i64, u32)> {
        self.older
            .into_iter()
            .zip(Self::OLDER)
            .chain([(self.five_until, 300), (self.minute_until, 60)])
            .filter_map(|(until, width)| until.map(|at| (at, width)))
    }

    pub fn widest(self) -> u32 {
        self.periods().next().map_or(0, |(_, width)| width)
    }

    pub(crate) fn clipped(mut self, mut start: i64, end: i64) -> Option<Self> {
        for time in self
            .older
            .iter_mut()
            .chain([&mut self.five_until, &mut self.minute_until])
        {
            *time = time.map(|t| t.min(end)).filter(|&t| t > start);
            if let Some(t) = *time {
                start = t;
            }
        }
        (self.widest() > 0).then_some(self)
    }
}

/// Frozen evidence of the historical clock used by one report. Counts
/// describe the requested time range, never the whole host installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playback {
    pub runtime: Runtime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<MarkClock>,
    /// End of the span replayed using strictly prior, weekly public fits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_fit_until: Option<i64>,
    pub requested_seconds: u32,
    pub effective_seconds: u32,
    pub coverage_seconds: u32,
    pub covered_windows: u64,
    pub total_windows: u64,
    pub estimated: bool,
}

impl Playback {
    pub(crate) fn bars(request: Option<Runtime>, requested: u32, actual: u32, span: i64) -> Self {
        let runtime = request
            .unwrap_or_default()
            .resolve(Evaluation::Close, Matching::Bars);
        Self {
            runtime,
            marks: None,
            historical_fit_until: None,
            requested_seconds: requested,
            effective_seconds: actual,
            coverage_seconds: actual,
            covered_windows: 0,
            total_windows: (span.max(0) / i64::from(actual)) as u64,
            estimated: true,
        }
    }
    pub fn description(&self) -> String {
        let pct = 100. * self.covered_windows as f64 / self.total_windows.max(1) as f64;
        let step = if self.requested_seconds == self.effective_seconds {
            format!("{} 秒采样", self.effective_seconds)
        } else {
            format!(
                "请求 {} 秒，历史可用 {} 秒",
                self.requested_seconds, self.effective_seconds
            )
        };
        let mode = if self.runtime.matching == Matching::Bars {
            "K 线估算撮合"
        } else if self.covered_windows == 0 {
            "缺少逐笔，K 线估算撮合"
        } else if self.covered_windows < self.total_windows {
            "逐笔撮合，缺口使用 K 线估算"
        } else {
            "逐笔撮合"
        };
        let partial = if self.coverage_seconds > self.effective_seconds
            && self.covered_windows < self.total_windows
        {
            format!("。未覆盖窗口保留 {} 秒 K 线", self.coverage_seconds)
        } else {
            String::new()
        };
        let evaluation =
            if self.runtime.evaluation.intrabar() && self.covered_windows < self.total_windows {
                "。缺少逐笔的窗口仅按收盘评估，无法重现盘中顺序"
            } else {
                ""
            };
        let marks = self.marks.map_or_else(String::new, |m| {
            format!("。较早标记价按已收盘 K 线读取，最长 {} 秒", m.widest())
        });
        let history = if self.historical_fit_until.is_some() {
            "。原模型生效前按周用当时已收盘行情训练，结果为历史估算"
        } else {
            ""
        };
        format!(
            "{step} · {mode} · 逐笔覆盖 {pct:.2}%（{}/{}）{partial}{evaluation}{marks}{history}。",
            self.covered_windows, self.total_windows
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ordered {
    pub runtime: Runtime,
    pub until: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evaluation_never_changes_the_fill_policy() {
        for (e, count) in [
            (Evaluation::Trade, 8),
            (Evaluation::Ms20, 5),
            (Evaluation::Ms200, 2),
            (Evaluation::Close, 0),
        ] {
            for m in [Matching::Trades, Matching::Bars] {
                let r = Runtime {
                    evaluation: e,
                    matching: m,
                }
                .resolve(Evaluation::Close, Matching::Bars);
                let mut clock = Trigger::default();
                let n = [0, 0, 19, 20, 55, 199, 200, 220]
                    .into_iter()
                    .filter(|&ms| clock.due(r.evaluation, ms))
                    .count();
                assert_eq!(n, count);
                assert_eq!(r.matching, m);
            }
        }
    }
}
