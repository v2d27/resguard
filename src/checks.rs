//! Looks for problems that do not show in the usage: disks, services, heat and certificates.

use crate::config::Checks;
use crate::i18n::{tr, trf};
use crate::sample::Level;
use crate::security::{self, Certificate};
use crate::units::run;
use crate::hardware;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// The same key is the same problem.
    pub key: String,
    pub title: String,
    pub detail: String,
    pub level: Level,
    /// Page of the window that helps.
    pub page: i32,
    /// Existed before Resguard looked for the first time: nothing new to tell.
    pub old_news: bool,
}

/// How often other programs are asked, and how often the temperature is read.
const EVERY: Duration = Duration::from_secs(600);
const HEAT_EVERY: Duration = Duration::from_secs(30);
/// So many hot looks in a row are no short peak.
const HOT_LOOKS: u32 = 4;
const DAY: Duration = Duration::from_secs(86400);

#[derive(Default)]
pub struct Watcher {
    at: Option<Instant>,
    heat_at: Option<Instant>,
    certificates_at: Option<Instant>,
    hot: u32,
    first_done: bool,
    /// When the user was told.
    told: HashMap<String, Instant>,
}

impl Watcher {
    pub fn is_due(&mut self, now: Instant) -> bool {
        let due = self.at.is_none_or(|t| now.duration_since(t) >= EVERY);
        if due {
            self.at = Some(now);
        }
        due
    }

    /// They change slowly, and some are asked for over the network.
    pub fn certificates_due(&mut self, now: Instant) -> bool {
        let due = self.certificates_at.is_none_or(|t| now.duration_since(t) >= DAY);
        if due {
            self.certificates_at = Some(now);
        }
        due
    }

    pub fn heat(&mut self, now: Instant, c: &Checks, read: impl Fn() -> Option<f64>) -> Option<Problem> {
        if !c.temperature || self.heat_at.is_some_and(|t| now.duration_since(t) < HEAT_EVERY) {
            return None;
        }
        self.heat_at = Some(now);
        let t = read()?;
        self.hot = if t >= c.temperature_limit { self.hot + 1 } else { 0 };
        (self.hot >= HOT_LOOKS).then(|| Problem {
            key: "heat".into(),
            title: tr("The processor is very hot"),
            detail: trf("{} °C for more than a minute. Dust or a blocked fan can be the reason.", &[&format!("{t:.0}")]),
            level: Level::Critical,
            page: 70,
            old_news: false,
        })
    }

    /// Only what the user does not know yet, or was told a day ago.
    pub fn new_ones(&mut self, now: Instant, found: Vec<Problem>, everything: bool) -> Vec<Problem> {
        if everything {
            // A service that runs again may fail again.
            self.told.retain(|k, _| !k.starts_with("service ") || found.iter().any(|p| p.key == *k));
        }
        let first = everything && !self.first_done;
        self.first_done |= everything;
        found.into_iter().filter(|p| {
            let again = p.key.starts_with("service ") || self.told.get(&p.key).is_some_and(|t| now.duration_since(*t) < DAY);
            let known = self.told.contains_key(&p.key) && again;
            if !known {
                self.told.insert(p.key.clone(), now);
            }
            !known && !(first && p.old_news)
        }).collect()
    }
}

/// The hottest core. The places do not change while the computer runs, so they are looked up once.
pub fn processor_heat() -> Option<f64> {
    static FILES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FILES.get_or_init(hardware::processor_heat_files).iter()
        .filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse::<f64>().ok()).max_by(f64::total_cmp).map(|v| v / 1000.0)
}

pub fn failed_services() -> Vec<(String, bool)> {
    let ask = |user: bool| {
        let args = [if user { "--user" } else { "--system" }, "--no-pager", "list-units", "--type=service", "--state=failed", "--plain", "--no-legend"];
        let text = run("systemctl", &args).unwrap_or_default();
        text.lines().filter_map(|l| l.split_whitespace().next()).map(|n| (n.to_string(), user)).collect::<Vec<_>>()
    };
    ask(false).into_iter().chain(ask(true)).take(50).collect()
}

fn about_certificate(c: &Certificate, days: i64) -> Option<Problem> {
    let left = c.days_left?;
    (left <= days).then(|| Problem {
        key: format!("certificate {}", c.place),
        title: if left < 0 { tr("A certificate has run out") } else { tr("A certificate runs out soon") },
        detail: if left < 0 { c.place.clone() } else { trf("{}: {} days left", &[&c.place, &left.to_string()]) },
        level: if left < 0 { Level::Critical } else { Level::Warn },
        page: 13,
        old_news: false,
    })
}

/// Asks other programs, so only on a thread.
pub fn look(c: &Checks, certificates: bool) -> Vec<Problem> {
    let mut v = vec![];
    if c.disk_health {
        v.extend(hardware::drives().into_iter().filter(|d| d.healthy == Some(false)).map(|d| Problem {
            key: format!("disk {}", d.device),
            title: tr("A disk reports a problem"),
            detail: trf("{}: save your files now.", &[&if d.model.is_empty() { d.device } else { d.model }]),
            level: Level::Critical,
            page: 72,
            old_news: false,
        }));
    }
    if c.failed_services {
        v.extend(failed_services().into_iter().map(|(name, user)| Problem {
            key: format!("service {user} {name}"),
            title: tr("A service failed"),
            detail: name,
            level: Level::Warn,
            page: 8,
            old_news: true,
        }));
    }
    if c.certificates && certificates {
        v.extend(security::certificates(&c.certificate_list).iter().filter_map(|x| about_certificate(x, c.certificate_days as i64)));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_everything_once() {
        let p = |key: &str, old_news| Problem { key: key.into(), title: "".into(), detail: "".into(), level: Level::Warn, page: 0, old_news };
        let (t, mut w) = (Instant::now(), Watcher::default());
        let first = vec![p("service false a", true), p("disk x", false)];
        assert_eq!(w.new_ones(t, first.clone(), true), [p("disk x", false)], "an old failure is no news");
        assert!(w.new_ones(t, first.clone(), true).is_empty());
        assert_eq!(w.new_ones(t, vec![p("service false b", true)], true).len(), 1, "a new failure");
        assert_eq!(w.new_ones(t, first.clone(), true).len(), 1, "a ran again and failed again");
        assert_eq!(w.new_ones(t + DAY, first, true), [p("disk x", false)], "a broken disk every day, a failed service once");
        assert!(w.is_due(t) && !w.is_due(t + Duration::from_secs(60)) && w.is_due(t + EVERY));
    }

    #[test]
    fn short_heat_is_ignored() {
        let (t, mut w, c) = (Instant::now(), Watcher::default(), Checks::default());
        let at = |i: u64| t + HEAT_EVERY * i as u32;
        assert!((0..3).all(|i| w.heat(at(i), &c, || Some(99.0)).is_none()));
        assert!(w.heat(at(2), &c, || panic!("not that often")).is_none());
        assert!(w.heat(at(3), &c, || Some(99.0)).is_some());
        assert!(w.heat(at(4), &c, || Some(60.0)).is_none() && w.heat(at(5), &c, || Some(99.0)).is_none());
    }

    #[test]
    fn certificates_near_their_end() {
        let c = |days_left| Certificate { place: "a.org".into(), subject: "".into(), until: "".into(), days_left };
        assert!(about_certificate(&c(Some(30)), 14).is_none() && about_certificate(&c(None), 14).is_none());
        assert_eq!(about_certificate(&c(Some(5)), 14).unwrap().level, Level::Warn);
        assert_eq!(about_certificate(&c(Some(-1)), 14).unwrap().level, Level::Critical);
    }
}
