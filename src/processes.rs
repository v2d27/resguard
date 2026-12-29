//! Processes of the logged-in user: list, suggestions, and ending them safely.

use crate::config::{AppName, Processes};
use crate::units;
use std::collections::HashMap;
use std::fs::{read_dir, read_to_string};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id {
    pub pid: i32,
    /// Start time from the kernel. A new process with the same number has another one.
    pub start: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Memory,
    Busy,
    BusyNow,
    Leftover,
}

#[derive(Clone, Debug)]
pub struct Process {
    pub id: Id,
    pub name: String,
    pub memory: u64,
    /// Used CPU cores.
    pub cores: f64,
    pub age_secs: f64,
    pub protected: bool,
    pub reason: Option<Reason>,
}

struct Stat {
    name: String,
    parent: i32,
    ticks: u64,
    start: u64,
}

fn parse_stat(text: &str) -> Option<Stat> {
    // The name is in brackets and may contain spaces and brackets.
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    let f: Vec<&str> = text.get(close + 2..)?.split(' ').collect();
    let n = |i: usize| f.get(i)?.parse::<u64>().ok();
    Some(Stat {
        name: text[open + 1..close].to_string(),
        parent: f.get(1)?.parse().ok()?,
        ticks: n(11)? + n(12)?,
        start: n(19)?,
    })
}

fn stat(pid: i32) -> Option<Stat> {
    parse_stat(&read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

fn constant(name: libc::c_int) -> u64 {
    // SAFETY: sysconf only reads a system constant.
    unsafe { libc::sysconf(name) }.max(1) as u64
}

/// `node server.js` says more than `node`. Other arguments are not shown, they may hold passwords.
fn describe(name: &str, cmdline: &str) -> String {
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let args: Vec<&str> = cmdline.split('\0').flat_map(|a| a.split(' ')).filter(|a| !a.is_empty()).collect();
    if let Some(kind) = args.iter().find_map(|a| a.strip_prefix("--type=")) {
        return format!("{name} ({kind})");
    }
    let runs_script = ["node", "python", "java", "bash", "sh", "ruby", "perl", "deno", "bun"]
        .iter()
        .any(|i| args.first().is_some_and(|a| base(a).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') == *i));
    if runs_script
        && let Some(script) = args.get(1).filter(|a| !a.starts_with('-')) {
            return format!("{} {}", base(args[0]), base(script));
        }
    name.to_string()
}

/// The app that a process belongs to.
pub fn part_of(pid: i32, names: &[AppName]) -> Option<String> {
    let unit = unit_of(pid)?;
    Some(if unit.starts_with("vte-spawn-") { "Terminal".into() } else { units::friendly(&unit, names) })
}

fn unit_of(pid: i32) -> Option<String> {
    let text = read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    text.trim().rsplit('/').next().map(str::to_string)
}

#[derive(Default)]
pub struct ProcessSampler {
    last: HashMap<Id, u64>,
    at: Option<Instant>,
}

impl ProcessSampler {
    pub fn read(&mut self, c: &Processes, memory_total: u64) -> Vec<Process> {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let (hz, page) = (constant(libc::_SC_CLK_TCK) as f64, constant(libc::_SC_PAGESIZE));
        let uptime: f64 = read_to_string("/proc/uptime")
            .ok()
            .and_then(|t| t.split(' ').next()?.parse().ok())
            .unwrap_or(0.0);
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).filter(|s| *s > 0.0);

        let mut found = Vec::new();
        for e in read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            if !e.metadata().is_ok_and(|m| m.uid() == uid) {
                continue;
            }
            if let Some(s) = stat(pid) {
                found.push((pid, s));
            }
        }
        // Processes whose starter is gone are handed over to the systemd of the user.
        let manager = found.iter().find(|(_, s)| s.name == "systemd" && s.parent == 1).map(|(p, _)| *p);
        let mut ticks = HashMap::with_capacity(found.len());
        let mut out = Vec::with_capacity(found.len());
        for (pid, s) in found {
            let id = Id { pid, start: s.start };
            ticks.insert(id, s.ticks);
            // Own memory: resident without the part shared with other processes.
            let statm = read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
            let f: Vec<u64> = statm.split(' ').filter_map(|v| v.trim().parse().ok()).collect();
            let memory = match f[..] {
                [_, resident, shared, ..] => resident.saturating_sub(shared) * page,
                _ => 0,
            };
            let cores = match (self.last.get(&id), secs) {
                (Some(old), Some(secs)) => s.ticks.saturating_sub(*old) as f64 / hz / secs,
                _ => 0.0,
            };
            let age_secs = (uptime - s.start as f64 / hz).max(0.0);
            let average = if age_secs > 0.0 { s.ticks as f64 / hz / age_secs } else { 0.0 };
            let protected = pid == std::process::id() as i32
                || Some(pid) == manager
                || c.protected.iter().any(|p| units::glob(p, &s.name));
            let memory_share = memory as f64 / memory_total.max(1) as f64 * 100.0;
            let reason = if protected {
                None
            } else if memory_share >= c.suggest_memory_percent {
                Some(Reason::Memory)
            } else if age_secs >= c.suggest_busy_minutes * 60.0 && average * 100.0 >= c.suggest_core_percent {
                Some(Reason::Busy)
            } else if Some(s.parent) == manager
                && memory >= c.suggest_leftover_mb * 1024 * 1024
                && unit_of(pid).is_some_and(|u| u.starts_with("vte-spawn-"))
            {
                Some(Reason::Leftover)
            } else {
                None
            };
            out.push(Process { id, name: s.name, memory, cores, age_secs, protected, reason });
        }
        self.last = ticks;
        self.at = Some(now);
        out
    }
}

/// Marks the `count` biggest processes that may be ended.
pub fn suggest_top(list: &mut [Process], count: usize, reason: Reason, size: impl Fn(&Process) -> f64) {
    let mut order: Vec<usize> = (0..list.len()).filter(|&i| !list[i].protected && size(&list[i]) > 0.0).collect();
    order.sort_by(|&a, &b| size(&list[b]).total_cmp(&size(&list[a])));
    for i in order.into_iter().take(count) {
        list[i].reason.get_or_insert(reason);
    }
}

/// When the newest process with this name started, in seconds since 1970.
pub fn started_at(name: &str) -> Option<f64> {
    let boot: f64 = read_to_string("/proc/stat").ok()?.lines().find_map(|l| l.strip_prefix("btime "))?.trim().parse().ok()?;
    let hz = constant(libc::_SC_CLK_TCK) as f64;
    read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|e| stat(e.file_name().to_str()?.parse().ok()?))
        .filter(|s| s.name == name)
        .map(|s| boot + s.start as f64 / hz)
        .max_by(f64::total_cmp)
}

/// Fills in the longer name; only needed for the rows that are shown.
pub fn full_name(p: &Process) -> String {
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", p.id.pid)).unwrap_or_default();
    describe(&p.name, &String::from_utf8_lossy(&cmdline))
}

pub fn is_running(id: Id) -> bool {
    stat(id.pid).is_some_and(|s| s.start == id.start)
}

/// Asks the process to end, or ends it at once with `force`.
pub fn end(id: Id, force: bool) -> Result<(), String> {
    // The descriptor stays tied to this one process, so the signal cannot reach another
    // process that got the same number in the meantime.
    // SAFETY: plain system calls with valid arguments; the descriptor is closed below.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, id.pid, 0) } as libc::c_int;
    if fd < 0 {
        return Ok(()); // already gone
    }
    let result = if is_running(id) {
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        let r = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, signal, std::ptr::null::<libc::siginfo_t>(), 0) };
        if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
    } else {
        Ok(())
    };
    unsafe { libc::close(fd) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    #[test]
    fn reads_names_with_brackets() {
        let s = parse_stat("7 (a) b) S 1 7 7 0 -1 0 0 0 0 0 30 12 0 0 20 0 1 0 999 0 0").unwrap();
        assert_eq!((s.name.as_str(), s.parent, s.ticks, s.start), ("a) b", 1, 42, 999));
    }

    #[test]
    fn names_are_helpful_and_hide_arguments() {
        assert_eq!(describe("node", "/usr/bin/node\0/app/server.js\0--token=abc\0"), "node server.js");
        assert_eq!(describe("chrome", "/opt/chrome --type=renderer --x"), "chrome (renderer)");
        assert_eq!(describe("curl", "curl\0-H\0Authorization: abc\0"), "curl");
        assert_eq!(describe("python3", "python3\0-c\0secret\0"), "python3");
    }

    #[test]
    fn ends_only_the_same_process() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let id = Id { pid, start: stat(pid).unwrap().start };
        end(Id { pid, start: id.start + 1 }, true).unwrap();
        assert!(is_running(id), "another start time is another process");
        end(id, false).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(!is_running(id));
        assert!(end(id, true).is_ok(), "already gone is fine");
    }

    #[test]
    fn names_the_biggest_when_something_runs_out() {
        let p = |pid, memory, protected| Process {
            id: Id { pid, start: 0 }, name: "x".into(), memory, cores: 0.0, age_secs: 1.0, protected, reason: None,
        };
        let mut l = vec![p(1, 10, false), p(2, 99, true), p(3, 50, false), p(4, 30, false)];
        suggest_top(&mut l, 2, Reason::Memory, |p| p.memory as f64);
        let marked: Vec<i32> = l.iter().filter(|p| p.reason.is_some()).map(|p| p.id.pid).collect();
        assert_eq!(marked, [3, 4]);
        suggest_top(&mut l, 2, Reason::BusyNow, |p| p.cores);
        assert_eq!(l[0].reason, None, "idle processes are not blamed for a busy processor");
    }

    #[test]
    fn suggests_heavy_processes_but_never_protected_ones() {
        let mut c = Config::default().processes;
        c.suggest_memory_percent = 0.0;
        let list = ProcessSampler::default().read(&c, 1 << 34);
        let me = list.iter().find(|p| p.id.pid == std::process::id() as i32).unwrap();
        assert!(me.protected && me.reason.is_none());
        assert!(list.iter().any(|p| p.reason == Some(Reason::Memory)));
        assert!(list.iter().filter(|p| p.name == "gnome-shell").all(|p| p.protected && p.reason.is_none()));
    }
}
