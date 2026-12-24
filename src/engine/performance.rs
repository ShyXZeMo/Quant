//! Task-wide, settled-trade protection shared by both sides. Daily limits
//! reset at 00:00 UTC. A rolling halt survives the day and restarts.
use crate::strategy::{Performance, Response};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Alert {
    ts: i64,
    reason: String,
    action: Response,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub events: VecDeque<Alert>,
    pub count: u64,
    pub halt_at: Option<i64>,
    pub paused_today: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Monitor {
    pub report: Outcome,
    recent: VecDeque<f64>,
    total: f64,
    streak: u32,
    rolling_negative: bool,
    daily_warning: bool,
    drawdown_warning: bool,
}
impl Monitor {
    fn event(&mut self, ts: i64, reason: &str, action: Response) {
        self.report.count += 1;
        if self.report.events.len() == 100 {
            self.report.events.pop_front();
        }
        self.report.events.push_back(Alert {
            ts,
            reason: reason.into(),
            action,
        });
    }
    pub fn reset_day(&mut self) {
        self.report.paused_today = false;
        self.daily_warning = false;
        self.streak = 0;
    }
    pub fn settle(&mut self, p: &Performance, ts: i64, net: f64) {
        self.streak = if net < 0. {
            self.streak.saturating_add(1)
        } else {
            0
        };
        if self.streak == p.loss_streak && !self.report.paused_today {
            self.report.paused_today = p.streak_action == Response::Pause;
            let reason = if self.report.paused_today {
                "loss_streak"
            } else {
                "loss_streak_warning"
            };
            self.event(ts, reason, p.streak_action);
        }
        self.recent.push_back(net);
        self.total += net;
        if self.recent.len() > p.decay_window {
            self.total -= self.recent.pop_front().unwrap();
        }
        self.total = super::money(self.total);
        let negative = self.recent.len() == p.decay_window && self.total < 0.;
        if negative && !self.rolling_negative && self.report.halt_at.is_none() {
            let reason = if p.decay_action == Response::Pause {
                self.report.halt_at = Some(ts);
                "negative_rolling_net_pnl"
            } else {
                "rolling_loss_warning"
            };
            self.event(ts, reason, p.decay_action);
        }
        self.rolling_negative = negative;
    }
    pub fn mark(&mut self, p: &Performance, ts: i64, opening: f64, equity: f64, peak: f64) -> bool {
        let daily = opening > 0. && opening - equity >= opening * p.daily_loss_fraction / 2.;
        let dd = peak - equity >= peak * p.drawdown_fraction / 2.;
        if daily && !self.daily_warning {
            self.event(ts, "daily_loss_warning", Response::Warn);
        }
        if dd && !self.drawdown_warning {
            self.event(ts, "drawdown_warning", Response::Warn);
        }
        self.daily_warning = daily;
        self.drawdown_warning = dd;
        self.report.paused_today || self.report.halt_at.is_some()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settlements_share_one_window_and_a_new_day_only_releases_daily_pause() {
        let mut m = Monitor::default();
        let p = Performance {
            loss_streak: 2,
            decay_window: 3,
            ..Default::default()
        };
        m.settle(&p, 90, -1.);
        assert!(!m.mark(&p, 90, 100., 98., 100.));
        assert!(!m.mark(&p, 100, 100., 98., 100.));
        assert_eq!(m.report.count, 1);
        m.settle(&p, 200, -1.);
        assert!(m.mark(&p, 200, 100., 98., 100.));
        let mut m: Monitor = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        m.reset_day();
        assert!(!m.mark(&p, 86400, 98., 98., 100.));
        m.settle(&p, 86410, 0.5);
        assert_eq!(m.report.halt_at, Some(86410));
        m.reset_day();
        assert!(m.mark(&p, 172800, 98.5, 98.5, 100.));
    }
}
