//! systemd / cgroup helpers: which apps run, what they use, and what may be limited.

use crate::config::{AppName, Rule};
use std::collections::{BTreeMap, HashMap};
use std::fs::{read_dir, read_to_string};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn user_root() -> PathBuf {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"))
}

/// `app-google\x2dchrome.scope` -> `app-google-chrome.scope`
pub fn unescape(unit: &str) -> String {
    let mut out = Vec::new();
    let b = unit.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'x') && i + 4 <= b.len()
            && let Some(v) = unit.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 4;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `*` matches any text.
pub fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    if !pattern.contains('*') {
        return rest.is_empty();
    }
    let parts: Vec<&str> = parts.collect();
    let (last, middle) = parts.split_last().expect("pattern has a star");
    for p in middle {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

pub fn matches(rule: &Rule, unit: &str) -> bool {
    let plain = unescape(unit);
    rule.units.iter().any(|p| glob(p, unit) || glob(p, &plain))
}

#[derive(Clone, Debug)]
pub struct Unit {
    pub name: String,
    pub dir: PathBuf,
    pub user: bool,
    /// Another one when the unit was started again under the same name.
    pub inode: u64,
}

fn walk(dir: &Path, user: bool, slices: bool, out: &mut Vec<Unit>) {
    let Ok(entries) = read_dir(dir) else { return };
    for e in entries.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let leaf = name.ends_with(".scope") || name.ends_with(".service");
        let slice = name.ends_with(".slice");
        if leaf || (slice && slices) {
            out.push(Unit { name, dir: e.path(), user, inode: std::os::unix::fs::DirEntryExt::ino(&e) });
        }
        if slice {
            walk(&e.path(), user, slices, out);
        }
    }
}

/// Units of the logged-in user, slices included. Only these can be limited without root.
pub fn user_units() -> Vec<Unit> {
    let mut v = Vec::new();
    walk(&user_root(), true, true, &mut v);
    v
}

/// Cached files and folders that Linux drops as soon as somebody needs the memory.
pub fn reclaimable(stat: &str) -> u64 {
    field(stat, "inactive_file") + field(stat, "slab_reclaimable")
}

/// Memory that is really in use, without caches that can be dropped.
pub fn memory(dir: &Path) -> u64 {
    let current: u64 = read_to_string(dir.join("memory.current"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    let stat = read_to_string(dir.join("memory.stat")).unwrap_or_default();
    current.saturating_sub(reclaimable(&stat))
}

pub fn field(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

fn cpu_usec(dir: &Path) -> u64 {
    field(&read_to_string(dir.join("cpu.stat")).unwrap_or_default(), "usage_usec")
}

/// Command of the biggest process in the unit.
fn main_command(dir: &Path) -> Option<String> {
    let procs = read_to_string(dir.join("cgroup.procs")).ok()?;
    let pid = procs.lines().max_by_key(|p| {
        read_to_string(format!("/proc/{p}/statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0)
    })?;
    Some(read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_string())
}

pub fn friendly(unit: &str, names: &[AppName]) -> String {
    let plain = unescape(unit);
    if let Some(n) = names.iter().find(|n| plain.contains(&n.contains)) {
        return n.name.clone();
    }
    let base = plain
        .trim_end_matches(".scope")
        .trim_end_matches(".service")
        .trim_start_matches("app-gnome-")
        .trim_start_matches("app-")
        .trim_start_matches("snap.");
    let base = base.split('@').next().unwrap_or(base);
    let base = match base.rsplit_once('-') {
        Some((head, tail)) if tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => base,
    };
    // org.gnome.Nautilus -> Nautilus
    match base.rsplit_once('.') {
        Some((head, tail)) if head.contains('.') && !tail.is_empty() => tail.to_string(),
        _ => base.to_string(),
    }
}

#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    pub units: Vec<String>,
    pub user: bool,
    pub memory: u64,
    /// Used CPU cores.
    pub cores: f64,
    /// Since the first of its processes was started.
    pub age_secs: Option<f64>,
}

/// Start of the oldest process in a unit, in seconds after the start of the computer.
fn started(dir: &Path) -> Option<f64> {
    let procs = read_to_string(dir.join("cgroup.procs")).unwrap_or_default();
    let own = procs.lines().filter_map(|p| crate::processes::start_secs(p.parse().ok()?)).reduce(f64::min);
    // Some services keep their processes in groups below their own.
    own.or_else(|| {
        let below = read_dir(dir).ok()?.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        below.filter_map(|e| started(&e.path())).reduce(f64::min)
    })
}

#[derive(Default)]
pub struct AppSampler {
    /// Start of every unit by its inode. It never changes, so each unit is asked once.
    started: HashMap<u64, f64>,
    last: HashMap<PathBuf, u64>,
    at: Option<Instant>,
}

impl AppSampler {
    /// All apps, biggest memory first.
    pub fn read(&mut self, names: &[AppName]) -> Vec<App> {
        let mut units = Vec::new();
        walk(&user_root(), true, false, &mut units);
        walk(Path::new("/sys/fs/cgroup/system.slice"), false, false, &mut units);
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        let uptime = crate::hardware::uptime();
        let mut starts = HashMap::with_capacity(self.started.len());
        let mut seen = HashMap::new();
        let mut apps: BTreeMap<(String, bool), App> = BTreeMap::new();
        for u in units {
            let cpu = cpu_usec(&u.dir);
            let cores = match self.last.get(&u.dir) {
                Some(old) if secs > 0.0 => cpu.saturating_sub(*old) as f64 / 1e6 / secs,
                _ => 0.0,
            };
            seen.insert(u.dir.clone(), cpu);
            let name = if u.name.starts_with("vte-spawn-") {
                match main_command(&u.dir) {
                    Some(c) => format!("Terminal: {c}"),
                    None => "Terminal".into(),
                }
            } else {
                friendly(&u.name, names)
            };
            let app = apps.entry((name.clone(), u.user)).or_insert(App {
                name,
                units: vec![],
                user: u.user,
                memory: 0,
                cores: 0.0,
                age_secs: None,
            });
            app.memory += memory(&u.dir);
            app.cores += cores;
            if let Some(start) = self.started.get(&u.inode).copied().or_else(|| started(&u.dir)) {
                starts.insert(u.inode, start);
                // The oldest one counts when an app has several units.
                app.age_secs = Some(app.age_secs.unwrap_or(0.0).max(uptime - start));
            }
            app.units.push(u.name);
        }
        self.last = seen;
        self.started = starts;
        self.at = Some(now);
        let mut v: Vec<App> = apps.into_values().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.memory));
        v
    }
}

/// Runs a command and returns its output or a readable error.
pub fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("{program} failed ({})", out.status) } else { err })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_names() {
        assert_eq!(unescape(r"app-gnome-google\x2dchrome-12.scope"), "app-gnome-google-chrome-12.scope");
        assert_eq!(unescape(r"bad\x2"), r"bad\x2");
        assert_eq!(friendly("app-gnome-org.gnome.Nautilus-123.scope", &[]), "Nautilus");
        assert_eq!(friendly("clamav-daemon.service", &[]), "clamav-daemon");
        assert_eq!(friendly("docker.service", &[]), "docker");
    }

    #[test]
    fn apps_know_how_long_they_run() {
        let mut s = AppSampler::default();
        let (first, uptime) = (s.read(&[]), crate::hardware::uptime());
        // Nothing to see on a computer without systemd.
        assert!(first.iter().filter_map(|a| a.age_secs).all(|t| (0.0..=uptime + 1.0).contains(&t)));
        let known = s.started.len();
        assert_eq!(first.iter().any(|a| a.age_secs.is_some()), known > 0);
        s.read(&[]);
        assert!(s.started.len() <= known + 5, "gone units are forgotten");
    }

    #[test]
    fn patterns() {
        assert!(glob("app.slice", "app.slice"));
        assert!(!glob("app.slice", "app.slice2"));
        assert!(glob("app-*google-chrome-*.scope", "app-gnome-google-chrome-1.scope"));
        assert!(glob("snap.firefox.*", "snap.firefox.firefox-1.scope"));
        assert!(!glob("app-*code*.scope", "app-gnome-files-1.scope"));
        assert!(!glob("a*b*c", "acb"));
    }
}
