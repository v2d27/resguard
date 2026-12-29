//! systemd services of the computer and of the user.

use crate::units::{glob, run};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub about: String,
    pub user: bool,
    /// `active`, `inactive`, `failed`, `activating` …
    pub state: String,
    pub detail: String,
    /// `enabled`, `disabled`, `static` …
    pub at_start: String,
    /// Without caches, like on the Overview page.
    pub memory: Option<u64>,
    pub cpu_secs: Option<f64>,
    pub restarts: u32,
    /// Seconds after the start of the computer.
    pub since: f64,
    pub start_secs: f64,
    pub result: String,
    pub pid: i32,
    pub can_reload: bool,
}

const FIELDS: &str = "Id,Description,LoadState,ActiveState,SubState,UnitFileState,MemoryCurrent,CPUUsageNSec,NRestarts,\
ActiveEnterTimestampMonotonic,InactiveExitTimestampMonotonic,Result,MainPID,CanReload,ControlGroup";

fn parse(text: &str, user: bool) -> Vec<Service> {
    let block = |b: &str| {
        let get = |k: &str| b.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        if get("Id").is_empty() || get("LoadState") == "not-found" {
            return None;
        }
        // Without a value systemd writes "[not set]" or the highest number.
        let number = |k: &str| get(k).parse::<u64>().ok().filter(|n| *n != u64::MAX);
        let (entered, left) = (number("ActiveEnterTimestampMonotonic").unwrap_or(0), number("InactiveExitTimestampMonotonic").unwrap_or(0));
        Some(Service {
            name: get("Id").into(),
            about: get("Description").into(),
            user,
            state: get("ActiveState").into(),
            detail: get("SubState").into(),
            at_start: get("UnitFileState").into(),
            memory: number("MemoryCurrent").map(|all| match get("ControlGroup").strip_prefix('/') {
                Some(g) if !g.is_empty() => Some(crate::units::memory(&std::path::Path::new("/sys/fs/cgroup").join(g))).filter(|m| *m > 0).unwrap_or(all),
                _ => all,
            }),
            cpu_secs: number("CPUUsageNSec").map(|n| n as f64 / 1e9),
            restarts: number("NRestarts").unwrap_or(0) as u32,
            since: entered as f64 / 1e6,
            start_secs: entered.saturating_sub(left) as f64 / 1e6,
            result: get("Result").into(),
            pid: number("MainPID").unwrap_or(0) as i32,
            can_reload: get("CanReload") == "yes",
        })
    };
    text.split("\n\n").filter_map(block).collect()
}

fn scope(user: bool) -> &'static str {
    if user { "--user" } else { "--system" }
}

/// Failed ones first, then running ones, by name.
pub fn list() -> Result<Vec<Service>, String> {
    let mut v = vec![];
    for user in [false, true] {
        v.extend(parse(&run("systemctl", &[scope(user), "show", "*.service", "--all", "-p", FIELDS])?, user));
    }
    let rank = |s: &Service| match s.state.as_str() { "failed" => 0, "inactive" => 2, _ => 1 };
    v.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(v)
}

pub const VERBS: [&str; 7] = ["start", "stop", "restart", "reload", "enable", "disable", "reset-failed"];

/// Ubuntu asks for the administrator password by itself when a service of the computer is changed.
pub fn act(name: &str, user: bool, verb: &str) -> Result<(), String> {
    if !VERBS.contains(&verb) || !name.ends_with(".service") {
        return Err("not allowed".into());
    }
    run("systemctl", &[scope(user), verb, "--", name]).map(drop)
}

/// These would end the session or cut the connection.
pub fn is_protected(name: &str, protected: &[String]) -> bool {
    protected.iter().any(|p| glob(p, name))
}

pub fn configuration(name: &str, user: bool) -> String {
    run("systemctl", &[scope(user), "--no-pager", "cat", "--", name]).unwrap_or_else(|e| e)
}

/// What it needs, and what needs it.
pub fn dependencies(name: &str, user: bool) -> (Vec<String>, Vec<String>) {
    let text = run("systemctl", &[scope(user), "show", "-p", "Requires,Wants,RequiredBy,WantedBy", "--", name]).unwrap_or_default();
    let get = |keys: [&str; 2]| {
        let mut v: Vec<String> = keys
            .iter()
            .filter_map(|k| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')))
            .flat_map(|l| l.split_whitespace().map(crate::units::unescape))
            .collect();
        v.sort();
        v.dedup();
        v
    };
    (get(["Requires", "Wants"]), get(["RequiredBy", "WantedBy"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_systemd_blocks() {
        let text = "Id=a.service\nDescription=A = b\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=enabled\n\
            MemoryCurrent=1048576\nCPUUsageNSec=1500000000\nNRestarts=2\nActiveEnterTimestampMonotonic=5000000\n\
            InactiveExitTimestampMonotonic=4000000\nMainPID=7\nCanReload=yes\n\n\
            Id=gone.service\nLoadState=not-found\n\n\
            Id=b.service\nLoadState=loaded\nActiveState=failed\nMemoryCurrent=[not set]\nCPUUsageNSec=18446744073709551615\n";
        let v = parse(text, false);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].about.as_str(), v[0].memory, v[0].cpu_secs, v[0].restarts), ("A = b", Some(1 << 20), Some(1.5), 2));
        assert_eq!((v[0].since, v[0].start_secs, v[0].can_reload), (5.0, 1.0, true));
        assert_eq!((v[1].state.as_str(), v[1].memory, v[1].cpu_secs), ("failed", None, None));
    }

    #[test]
    fn only_known_verbs_and_services() {
        assert!(act("x.service", true, "mask").is_err());
        assert!(act("x.slice", true, "stop").is_err());
        let p = crate::config::Config::default().services.protected;
        assert!(is_protected("gdm.service", &p) && is_protected("systemd-logind.service", &p) && !is_protected("docker.service", &p));
    }
}
