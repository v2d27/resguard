//! Decides when a warning is shown.

use crate::config::{Alerts, Metric};
use crate::sample::{Level, level};
use std::time::{Duration, Instant};

#[derive(Default, Clone)]
pub struct State {
    /// Level that is currently reported to the user.
    shown: Option<Level>,
    shown_at: Option<Instant>,
    /// Usage is over the threshold since.
    high_since: Option<Instant>,
}

impl State {
    /// Usage is high and the user was not told yet.
    pub fn is_pending(&self) -> bool {
        self.high_since.is_some() && self.shown.is_none()
    }

    /// Returns the level to warn about, or `None` when there is nothing new.
    pub fn step(&mut self, now: Instant, percent: f64, m: &Metric, a: &Alerts) -> Option<Level> {
        let current = level(percent, m);
        if current == Level::Ok {
            self.high_since = None;
            if percent < m.warn - a.clear_margin {
                self.shown = None;
            }
            return None;
        }
        let since = *self.high_since.get_or_insert(now);
        if now.duration_since(since) < Duration::from_secs(a.hold_secs) {
            return None;
        }
        let worse = self.shown.is_none_or(|s| current > s);
        let again = self
            .shown_at
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(a.repeat_minutes * 60));
        if worse || again {
            self.shown = Some(current.max(self.shown.unwrap_or(Level::Ok)));
            self.shown_at = Some(now);
            return Some(current);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn waits_escalates_repeats_and_clears() {
        let c = Config::default();
        let (m, a) = (&c.metrics.0[1], &c.alerts); // memory: 80 / 90
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut s = State::default();
        assert_eq!(s.step(at(0), 85.0, m, a), None, "short peaks are ignored");
        assert_eq!(s.step(at(6), 85.0, m, a), Some(Level::Warn));
        assert_eq!(s.step(at(8), 85.0, m, a), None, "no repeat right away");
        assert_eq!(s.step(at(10), 92.0, m, a), Some(Level::Critical));
        assert_eq!(s.step(at(12), 85.0, m, a), None, "going down is not a new warning");
        assert_eq!(s.step(at(10 + 600), 92.0, m, a), Some(Level::Critical), "reminder");
        assert_eq!(s.step(at(612), 79.0, m, a), None);
        assert_eq!(s.step(at(614), 81.0, m, a), None);
        assert_eq!(s.step(at(621), 81.0, m, a), None, "still inside the clear margin");
        assert_eq!(s.step(at(623), 70.0, m, a), None);
        assert_eq!(s.step(at(625), 81.0, m, a), None);
        assert_eq!(s.step(at(632), 81.0, m, a), Some(Level::Warn), "new event after clearing");
    }
}
