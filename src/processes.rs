//! Processes of the logged-in user: list, suggestions, and ending them safely.

use crate::config::{AppName, Processes};
use crate::units;
use std::collections::HashMap;
use std::fs::{read_dir, read_to_string};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
    /// Memory only ever went up for a long time.
    Growing,
}

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub id: Id,
    pub name: String,
    pub parent: i32,
    /// Letter of the kernel: R, S, D, T, Z …
    pub state: char,
    pub threads: u32,
    pub uid: u32,
    pub mine: bool,
    pub memory: u64,
    /// Used CPU cores.
    pub cores: f64,
    pub age_secs: f64,
    pub protected: bool,
    pub reason: Option<Reason>,
}

struct Stat {
    name: String,
    state: char,
    parent: i32,
    threads: u32,
    nice: i32,
    virtual_bytes: u64,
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
        state: f.first()?.chars().next()?,
        parent: f.get(1)?.parse().ok()?,
        threads: n(17)? as u32,
        nice: f.get(16)?.parse().ok()?,
        virtual_bytes: n(20)?,
        ticks: n(11)? + n(12)?,
        start: n(19)?,
    })
}

fn stat(pid: i32) -> Option<Stat> {
    parse_stat(&read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Start of a process in seconds after the start of the computer.
pub fn start_secs(pid: i32) -> Option<f64> {
    Some(stat(pid)?.start as f64 / constant(libc::_SC_CLK_TCK) as f64)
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
    /// `all`: also the processes of other users, which can be seen but not ended.
    pub fn read(&mut self, c: &Processes, memory_total: u64, all: bool) -> Vec<Process> {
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
            let Ok(owner) = e.metadata().map(|m| m.uid()) else { continue };
            if !all && owner != uid {
                continue;
            }
            if let Some(s) = stat(pid) {
                found.push((pid, owner, s));
            }
        }
        // Processes whose starter is gone are handed over to the systemd of the user.
        let manager = found.iter().find(|(_, o, s)| *o == uid && s.name == "systemd" && s.parent == 1).map(|(p, ..)| *p);
        let mut ticks = HashMap::with_capacity(found.len());
        let mut out = Vec::with_capacity(found.len());
        for (pid, owner, s) in found {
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
            let mine = owner == uid;
            let protected = !mine
                || pid == std::process::id() as i32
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
            out.push(Process {
                id, name: s.name, parent: s.parent, state: s.state, threads: s.threads, uid: owner, mine,
                memory, cores, age_secs, protected, reason,
            });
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

/// Everything about one process that the list does not show.
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub program: String,
    pub folder: String,
    pub command: String,
    pub nice: i32,
    pub virtual_bytes: u64,
    pub read: Option<u64>,
    pub written: Option<u64>,
    /// Processor cores it may use.
    pub cores: usize,
    pub open_files: Vec<String>,
    pub sockets: Vec<u64>,
    /// Only the names: the values may be passwords.
    pub environment: Vec<String>,
    /// Whether the kernel let us look inside.
    pub readable: bool,
}

pub fn details(id: Id) -> Option<Details> {
    let s = stat(id.pid).filter(|s| s.start == id.start)?;
    let dir = std::path::PathBuf::from(format!("/proc/{}", id.pid));
    let link = |n: &str| std::fs::read_link(dir.join(n)).map(|p| p.display().to_string()).unwrap_or_default();
    let io = read_to_string(dir.join("io")).unwrap_or_default();
    let moved = |k: &str| io.lines().find_map(|l| l.strip_prefix(k)?.trim().parse().ok());
    let mut d = Details {
        program: link("exe"),
        folder: link("cwd"),
        command: String::from_utf8_lossy(&std::fs::read(dir.join("cmdline")).unwrap_or_default()).replace('\0', " ").trim().into(),
        nice: s.nice,
        virtual_bytes: s.virtual_bytes,
        read: moved("read_bytes:"),
        written: moved("write_bytes:"),
        cores: cores_of(id.pid),
        ..Details::default()
    };
    if let Ok(list) = read_dir(dir.join("fd")) {
        d.readable = true;
        for target in list.flatten().filter_map(|e| std::fs::read_link(e.path()).ok()).map(|p| p.display().to_string()) {
            match target.strip_prefix("socket:[").and_then(|t| t.strip_suffix(']')).and_then(|t| t.parse().ok()) {
                Some(inode) => d.sockets.push(inode),
                None => d.open_files.push(target),
            }
        }
        d.open_files.sort();
    }
    d.environment = String::from_utf8_lossy(&std::fs::read(dir.join("environ")).unwrap_or_default())
        .split('\0')
        .filter_map(|v| Some(v.split_once('=')?.0.to_string()))
        .collect();
    d.environment.sort();
    Some(d)
}

fn cores_of(pid: i32) -> usize {
    // SAFETY: the set is plain data of the size that is passed on.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        if libc::sched_getaffinity(pid, size_of::<libc::cpu_set_t>(), &mut set) != 0 {
            return 0;
        }
        libc::CPU_COUNT(&set) as usize
    }
}

/// Lets the process run on the first `count` cores only.
pub fn set_cores(id: Id, count: usize) -> Result<(), String> {
    each_thread(id, |tid| {
        // SAFETY: as above; the loop stays below the size of the set.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for i in 0..count.clamp(1, libc::CPU_SETSIZE as usize) {
                libc::CPU_SET(i, &mut set);
            }
            libc::sched_setaffinity(tid, size_of::<libc::cpu_set_t>(), &set)
        }
    })
}

/// 0 is normal, 19 the lowest. Ubuntu lets users only go down.
pub fn set_nice(id: Id, nice: i32) -> Result<(), String> {
    // SAFETY: plain system call.
    each_thread(id, |tid| unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) })
}

fn each_thread(id: Id, f: impl Fn(i32) -> libc::c_int) -> Result<(), String> {
    if !is_running(id) {
        return Err(crate::i18n::tr("The process has ended."));
    }
    let list = read_dir(format!("/proc/{}/task", id.pid)).map_err(|e| e.to_string())?;
    for tid in list.flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()) {
        if f(tid) != 0 {
            let e = std::io::Error::last_os_error();
            // A thread may end while we go through the list.
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e.to_string());
            }
        }
    }
    Ok(())
}

pub fn user_name(uid: u32) -> String {
    // SAFETY: the result is copied before anything else can call getpwuid on this thread.
    unsafe {
        let p = libc::getpwuid(uid);
        if p.is_null() { uid.to_string() } else { std::ffi::CStr::from_ptr((*p).pw_name).to_string_lossy().into_owned() }
    }
}

/// Order of a tree: every process right after its parent, with its depth. Siblings keep their order.
pub fn tree<'a>(list: &[&'a Process]) -> Vec<(&'a Process, usize)> {
    let known: std::collections::HashSet<i32> = list.iter().map(|p| p.id.pid).collect();
    let mut children: HashMap<i32, Vec<&'a Process>> = HashMap::new();
    let mut open = vec![];
    for &p in list.iter().rev() {
        if known.contains(&p.parent) && p.parent != p.id.pid {
            children.entry(p.parent).or_default().push(p);
        } else {
            open.push((p, 0));
        }
    }
    let mut out = Vec::with_capacity(list.len());
    while let Some((p, depth)) = open.pop() {
        out.push((p, depth));
        // Taken out, so that a wrong loop of parents cannot go on for ever.
        open.extend(children.remove(&p.id.pid).unwrap_or_default().into_iter().map(|c| (c, depth + 1)));
    }
    out
}

/// Finds processes whose memory keeps going up, which often is a leak.
#[derive(Default)]
pub struct Growth {
    seen: HashMap<Id, Vec<u64>>,
    at: Option<Instant>,
}

impl Growth {
    /// One look every 5 minutes, judged over one hour.
    const EVERY: u64 = 300;
    const LOOKS: usize = 12;

    pub fn is_due(&self) -> bool {
        self.at.is_none_or(|t| t.elapsed().as_secs() >= Self::EVERY)
    }

    pub fn add(&mut self, list: &[Process]) {
        self.at = Some(Instant::now());
        let mut old = std::mem::take(&mut self.seen);
        for p in list.iter().filter(|p| p.mine && p.memory > 50 << 20) {
            let mut v = old.remove(&p.id).unwrap_or_default();
            v.push(p.memory);
            if v.len() > Self::LOOKS {
                v.remove(0);
            }
            self.seen.insert(p.id, v);
        }
    }

    /// Programs that need more and more.
    pub fn names(&self) -> Vec<String> {
        let name = |id: &Id| Some(read_to_string(format!("/proc/{}/comm", id.pid)).ok()?.trim().to_string());
        self.seen.keys().filter(|id| self.is_growing(**id)).filter_map(name).collect()
    }

    pub fn is_growing(&self, id: Id) -> bool {
        self.seen.get(&id).is_some_and(|v| {
            let (first, last) = (v[0], v[v.len() - 1]);
            let up = v.windows(2).filter(|w| w[1] > w[0]).count();
            v.len() == Self::LOOKS && up >= Self::LOOKS - 3 && last > first + first / 2 && last - first > 200 << 20
        })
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
    signal(id, if force { libc::SIGKILL } else { libc::SIGTERM })
}

/// The ones that make sense by hand, with the meaning they usually have.
pub const SIGNALS: [(&str, i32); 6] = [
    ("HUP", libc::SIGHUP), ("INT", libc::SIGINT), ("QUIT", libc::SIGQUIT),
    ("USR1", libc::SIGUSR1), ("USR2", libc::SIGUSR2), ("ABRT", libc::SIGABRT),
];

pub fn signal(id: Id, signal: libc::c_int) -> Result<(), String> {
    // The descriptor stays tied to this one process, so the signal cannot reach another
    // process that got the same number in the meantime.
    // SAFETY: plain system calls with valid arguments; the descriptor is closed below.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, id.pid, 0) } as libc::c_int;
    if fd < 0 {
        return Ok(()); // already gone
    }
    let result = if is_running(id) {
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
        let s = parse_stat("7 (a) b) S 1 7 7 0 -1 0 0 0 0 0 30 12 0 0 20 5 3 0 999 4096 0").unwrap();
        assert_eq!((s.name.as_str(), s.parent, s.ticks, s.start), ("a) b", 1, 42, 999));
        assert_eq!((s.state, s.threads, s.nice, s.virtual_bytes), ('S', 3, 5, 4096));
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
            id: Id { pid, start: 0 }, name: "x".into(), memory, age_secs: 1.0, protected, ..Process::default()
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
        let list = ProcessSampler::default().read(&c, 1 << 34, false);
        let me = list.iter().find(|p| p.id.pid == std::process::id() as i32).unwrap();
        assert!(me.protected && me.reason.is_none());
        assert!(list.iter().any(|p| p.reason == Some(Reason::Memory)));
        assert!(list.iter().filter(|p| p.name == "gnome-shell").all(|p| p.protected && p.reason.is_none()));
    }

    #[test]
    fn other_users_are_only_shown() {
        let list = ProcessSampler::default().read(&Config::default().processes, 1 << 34, true);
        let first = list.iter().find(|p| p.id.pid == 1).unwrap();
        assert!(!first.mine && first.protected && first.reason.is_none());
        assert_eq!(user_name(0), "root");
    }

    #[test]
    fn tree_puts_children_below_their_parent() {
        let p = |pid, parent| Process { id: Id { pid, start: 0 }, parent, ..Process::default() };
        let l = [p(5, 2), p(1, 0), p(2, 1), p(3, 1), p(8, 9), p(9, 8)];
        let order: Vec<_> = tree(&l.iter().collect::<Vec<_>>()).into_iter().map(|(p, d)| (p.id.pid, d)).collect();
        assert_eq!(order, [(1, 0), (2, 1), (5, 2), (3, 1)]);
    }

    #[test]
    fn details_priority_and_cores() {
        let mut child = Command::new("sleep").arg("30").env("TOP", "secret").spawn().unwrap();
        let id = Id { pid: child.id() as i32, start: stat(child.id() as i32).unwrap().start };
        std::thread::sleep(std::time::Duration::from_millis(50));
        set_nice(id, 10).unwrap();
        set_cores(id, 1).unwrap();
        let d = details(id).unwrap();
        signal(id, libc::SIGSTOP).unwrap();
        let mut stopped = ' ';
        // A busy computer needs a moment.
        for _ in 0..100 {
            stopped = stat(id.pid).unwrap().state;
            if stopped == 'T' {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((d.nice, d.cores, d.command.as_str(), stopped), (10, 1, "sleep 30", 'T'));
        assert!(d.readable && d.program.ends_with("sleep") && d.environment.contains(&"TOP".into()));
        assert!(!format!("{d:?}").contains("secret"));
        assert!(details(id).is_none() && set_nice(id, 11).is_err());
    }

    #[test]
    fn notices_memory_that_only_grows() {
        let mut g = Growth::default();
        let look = |pid, mb: u64| Process { id: Id { pid, start: 0 }, memory: mb << 20, mine: true, ..Process::default() };
        for i in 0..12 {
            g.add(&[look(1, 200 + i * 40), look(2, 900 + i % 2 * 300)]);
        }
        assert!(g.is_growing(Id { pid: 1, start: 0 }) && !g.is_growing(Id { pid: 2, start: 0 }));
    }
}
