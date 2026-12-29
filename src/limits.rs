//! Applies the limit rules through the systemd user manager. No root needed.

use crate::config::{Limits, Rule};
use crate::units::{self, Unit};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub type Props = Vec<(String, String)>;

/// Size of this computer, the base for the percentages.
#[derive(Clone, Copy, Debug)]
pub struct Machine {
    pub cores: f64,
    pub memory: u64,
    pub swap: u64,
}

/// What is active right now. Also kept on disk, so a restart can still remove it.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Applied(pub BTreeMap<String, Props>);

impl Applied {
    fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("RESGUARD_STATE") {
            return p.into();
        }
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        dir.join("resguard-limits.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        if let Ok(t) = serde_json::to_string(self) {
            let _ = std::fs::write(Self::path(), t);
        }
    }
}

fn share(total: u64, percent: u32) -> u64 {
    (total as f64 * percent as f64 / 100.0) as u64
}

/// systemd properties for one unit. `in_use` is the memory the unit uses now.
pub fn props(r: &Rule, m: &Machine, in_use: u64) -> Props {
    let mut p = Props::new();
    let mut add = |k: &str, v: String| p.push((k.into(), v));
    if r.cpu < 100 {
        add("CPUQuota", format!("{:.0}%", m.cores * r.cpu as f64));
    }
    if r.memory_soft < 100 {
        add("MemoryHigh", share(m.memory, r.memory_soft).to_string());
    }
    // A hard limit under the current use would close the app at once: wait until it fits.
    let hard = share(m.memory, r.memory_hard);
    if r.memory_hard < 100 && in_use < hard / 100 * 95 {
        add("MemoryMax", hard.to_string());
    }
    if r.swap < 100 && m.swap > 0 {
        add("MemorySwapMax", share(m.swap, r.swap).to_string());
    }
    if r.priority != 100 {
        add("CPUWeight", r.priority.to_string());
    }
    p
}

fn default_of(key: &str) -> &'static str {
    match key {
        "MemoryHigh" | "MemoryMax" | "MemorySwapMax" => "infinity",
        _ => "", // CPUQuota and CPUWeight: empty resets
    }
}

/// New settings for a unit, including the reset of settings that are no longer wanted.
fn change(old: Option<&Props>, new: &Props) -> Props {
    let mut out: Props = old
        .into_iter()
        .flatten()
        .filter(|(k, _)| !new.iter().any(|(n, _)| n == k))
        .map(|(k, _)| (k.clone(), default_of(k).to_string()))
        .collect();
    out.extend(new.iter().filter(|p| !old.is_some_and(|o| o.contains(p))).cloned());
    out
}

pub fn plan(l: &Limits, m: &Machine, running: &[Unit]) -> BTreeMap<String, Props> {
    let mut want = BTreeMap::new();
    for u in running {
        // The first matching rule wins.
        if let Some(r) = l.rules.iter().find(|r| r.enabled && units::matches(r, &u.name)) {
            let p = props(r, m, units::memory(&u.dir));
            if !p.is_empty() {
                want.insert(u.name.clone(), p);
            }
        }
    }
    want
}

fn set(unit: &str, p: &Props) -> Result<(), String> {
    let mut args: Vec<String> =
        ["--user", "set-property", "--runtime", "--", unit].iter().map(|s| s.to_string()).collect();
    args.extend(p.iter().map(|(k, v)| format!("{k}={v}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    units::run("systemctl", &args).map(drop)
}

/// Makes the running units match `want`. Returns the errors.
pub fn sync(applied: &mut Applied, want: BTreeMap<String, Props>, running: &[Unit]) -> Vec<String> {
    let mut errors = Vec::new();
    let before = applied.clone();
    let names: Vec<String> = applied.0.keys().chain(want.keys()).cloned().collect();
    for name in names {
        if !running.iter().any(|u| u.name == name) {
            applied.0.remove(&name); // the app was closed, its limits went with it
            continue;
        }
        let new = want.get(&name).cloned().unwrap_or_default();
        let diff = change(applied.0.get(&name), &new);
        if !diff.is_empty()
            && let Err(e) = set(&name, &diff) {
                errors.push(format!("{}: {e}", units::unescape(&name)));
                continue;
            }
        if new.is_empty() {
            applied.0.remove(&name);
        } else {
            applied.0.insert(name, new);
        }
    }
    if *applied != before {
        applied.save();
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    const M: Machine = Machine { cores: 12.0, memory: 16_000_000_000, swap: 4_000_000_000 };

    fn rule() -> Rule {
        let mut r = Config::default().limits.rules[0].clone();
        r.enabled = true;
        r
    }

    fn get<'a>(p: &'a Props, k: &str) -> Option<&'a str> {
        p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn percentages_become_real_values() {
        let p = props(&rule(), &M, 0);
        assert_eq!(get(&p, "CPUQuota"), Some("1020%"));
        assert_eq!(get(&p, "MemoryHigh"), Some("12000000000"));
        assert_eq!(get(&p, "MemoryMax"), Some("13600000000"));
        assert_eq!(get(&p, "MemorySwapMax"), Some("2400000000"));
        assert_eq!(get(&p, "CPUWeight"), None);
    }

    #[test]
    fn hard_limit_never_closes_a_running_app() {
        let p = props(&rule(), &M, 13_500_000_000);
        assert_eq!(get(&p, "MemoryMax"), None);
        assert!(get(&p, "MemoryHigh").is_some());
    }

    #[test]
    fn hundred_percent_means_no_limit() {
        let mut r = rule();
        (r.cpu, r.memory_soft, r.memory_hard, r.swap) = (100, 100, 100, 100);
        assert!(props(&r, &M, 0).is_empty());
    }

    #[test]
    fn only_differences_are_sent_and_old_values_are_reset() {
        let s = |k: &str, v: &str| (k.to_string(), v.to_string());
        let old = vec![s("CPUQuota", "600%"), s("MemoryMax", "5"), s("MemoryHigh", "4")];
        let new = vec![s("MemoryHigh", "3")];
        assert_eq!(change(Some(&old), &new), vec![s("CPUQuota", ""), s("MemoryMax", "infinity"), s("MemoryHigh", "3")]);
        assert!(change(Some(&old), &old).is_empty());
    }
}
