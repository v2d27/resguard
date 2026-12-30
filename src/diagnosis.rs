//! Why is the computer slow? Turns measurements into reasons in plain words, and into a report to share.

use crate::config::Processes;
use crate::hardware::{self as hw, Computer, Details};
use crate::i18n::{tr, trf};
use crate::processes::ProcessSampler;
use crate::sample::size;
use crate::{checks, history, vitals};
use std::collections::HashMap;
use std::fmt::Write;
use std::time::Duration;

/// Everything the reasons are found from.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub cpu: f64,
    pub cores: f64,
    pub load: f64,
    /// Share of the last minute in which something had to wait.
    pub waiting_cpu: f64,
    pub waiting_memory: f64,
    pub waiting_disk: f64,
    pub memory_total: f64,
    pub memory_available: f64,
    pub swap_total: f64,
    pub swap_used: f64,
    /// Bytes per second in both directions.
    pub swapping: f64,
    pub killed: u64,
    /// Path, kind, used share, read only.
    pub disks: Vec<(String, String, f64, bool)>,
    /// The busiest disk: name, share of the time, time of a request in ms.
    pub busiest: Option<(String, f64, f64)>,
    pub bad_disks: usize,
    pub heat: Option<f64>,
    pub throttled: u64,
    pub mhz: f64,
    pub mhz_max: f64,
    /// Program and its use in cores.
    pub by_cpu: Vec<(String, f64)>,
    /// Program and its memory.
    pub by_memory: Vec<(String, f64)>,
    pub growing: Vec<String>,
    pub failed: Vec<String>,
    pub uptime: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    /// 0 to know, 1 slows down, 2 slows down much
    pub level: i32,
    pub title: String,
    pub text: String,
    /// Page of the window that helps, and what its button says.
    pub page: i32,
}

/// A browser is many processes; together they are what the user knows.
fn by_program<'a>(list: impl Iterator<Item = (&'a str, f64)>) -> Vec<(String, f64)> {
    let mut sums: HashMap<&str, f64> = HashMap::new();
    list.for_each(|(name, x)| *sums.entry(name).or_default() += x);
    let mut v: Vec<(String, f64)> = sums.into_iter().map(|(n, x)| (n.to_string(), x)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.truncate(5);
    v
}

/// Measures for two seconds, so only on a thread.
pub fn measure(p: &Processes, limit: f64) -> Facts {
    let (mut details, mut sampler) = (Details::default(), ProcessSampler::default());
    let total = vitals::meminfo(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default(), "MemTotal");
    details.read();
    sampler.read(p, total, false);
    std::thread::sleep(Duration::from_secs(2));
    let (cpu, memory, disks) = details.read();
    let list = sampler.read(p, total, false);
    let mut f = Facts {
        cpu: cpu.cores.iter().map(|v| *v as f64).sum::<f64>() / cpu.cores.len().max(1) as f64,
        cores: cpu.cores.len() as f64,
        load: cpu.load[0],
        waiting_cpu: hw::pressure_minute("cpu"),
        waiting_memory: hw::pressure_minute("memory"),
        waiting_disk: hw::pressure_minute("io"),
        memory_total: memory.total as f64,
        memory_available: memory.available as f64,
        swap_total: memory.swap_total as f64,
        swap_used: memory.swap_total.saturating_sub(memory.swap_free) as f64,
        swapping: memory.swap_in + memory.swap_out,
        killed: memory.killed,
        disks: hw::volumes().into_iter().map(|v| (v.path, v.kind, v.percent.max(v.inodes), v.read_only)).collect(),
        busiest: disks.into_iter().map(|(n, s)| (n, s.busy, s.latency_ms)).max_by(|a, b| a.1.total_cmp(&b.1)),
        bad_disks: hw::drives().iter().filter(|d| d.healthy == Some(false)).count(),
        heat: cpu.temperature.filter(|t| *t > 0.0 && limit > 0.0),
        throttled: cpu.throttled,
        mhz: cpu.mhz,
        mhz_max: cpu.mhz_max,
        failed: checks::failed_services().into_iter().map(|(n, _)| n).collect(),
        uptime: hw::uptime(),
        ..Facts::default()
    };
    f.by_cpu = by_program(list.iter().map(|p| (p.name.as_str(), p.cores)));
    f.by_memory = by_program(list.iter().map(|p| (p.name.as_str(), p.memory as f64)));
    f
}

/// The worst first.
pub fn reasons(f: &Facts, limit: f64) -> Vec<Reason> {
    let mut v: Vec<Reason> = vec![];
    let mut add = |level, title: String, text: String, page| v.push(Reason { level, title, text, page });
    let percent = |x: f64| format!("{x:.0}%");
    let top = |list: &[(String, f64)], show: &dyn Fn(f64) -> String| list.iter().take(3).map(|(n, x)| format!("{n} {}", show(*x))).collect::<Vec<_>>().join(", ");
    let memory = &|x: f64| size(x);
    let cores = &|x: f64| trf("{} cores", &[&format!("{x:.1}")]);

    let free = f.memory_available / f.memory_total.max(1.0) * 100.0;
    if f.waiting_memory >= 5.0 || f.swapping > 5e6 {
        add(if f.waiting_memory >= 15.0 { 2 } else { 1 }, tr("There is not enough memory"),
            trf("Ubuntu moves memory to the disk and back, which is many times slower. The biggest: {}. End what you do not need.", &[&top(&f.by_memory, memory)]), 6);
    } else if free < 10.0 {
        add(1, tr("The memory is almost full"), trf("Only {} are left for programs. The biggest: {}.", &[&size(f.memory_available), &top(&f.by_memory, memory)]), 6);
    }
    if f.cpu >= 85.0 || f.waiting_cpu >= 25.0 {
        add(if f.waiting_cpu >= 40.0 { 2 } else { 1 }, tr("The processor has too much to do"),
            trf("{} busy, and programs waited for it {} of the last minute. The busiest: {}.", &[&percent(f.cpu), &percent(f.waiting_cpu), &top(&f.by_cpu, cores)]), 6);
    } else if let Some((name, c)) = f.by_cpu.first().filter(|(_, c)| *c >= 0.9 && f.cores > 1.0) {
        add(0, trf("{} keeps a core busy", &[name]), trf("It uses {} of {} cores. Only this program is slow because of it, not the whole computer.", &[&format!("{c:.1}"), &format!("{:.0}", f.cores)]), 6);
    }
    if f.waiting_disk >= 20.0 {
        let disk = f.busiest.as_ref().filter(|b| b.1 >= 50.0).map(|(n, b, ms)| trf("{} is busy {} of the time, a request takes {} ms.", &[n, &percent(*b), &format!("{ms:.0}")])).unwrap_or_default();
        let text = trf("Something had to wait for it {} of the last minute.", &[&percent(f.waiting_disk)]);
        add(if f.waiting_disk >= 50.0 { 2 } else { 1 }, tr("The disk cannot keep up"), format!("{text} {disk}").trim().into(), 72);
    }
    if f.bad_disks > 0 {
        add(2, tr("A disk reports a problem"), tr("The disk reports a problem. Save your files now."), 72);
    }
    for (path, _, used, read_only) in &f.disks {
        if *read_only && path == "/" {
            add(2, tr("The main disk is read only"), tr("Nothing can be saved. This can be a sign of a disk error."), 72);
        } else if *used >= 95.0 {
            add(if path == "/" { 2 } else { 0 }, trf("{} is full", &[path]), trf("{} of it is used. Programs fail when they cannot save.", &[&percent(*used)]), 4);
        }
    }
    if let Some(t) = f.heat.filter(|t| *t >= limit - 5.0) {
        add(if t >= limit { 2 } else { 1 }, tr("The processor is very hot"), trf("{} °C. It slows itself down to cool off. Dust or a blocked fan can be the reason.", &[&format!("{t:.0}")]), 70);
    } else if f.cpu >= 60.0 && f.mhz > 0.0 && f.mhz < f.mhz_max * 0.45 {
        add(1, tr("The processor runs slower than it could"), trf("{} of {} GHz although there is much to do. Look at the power mode in the settings of Ubuntu.", &[&format!("{:.1}", f.mhz / 1000.0), &format!("{:.1}", f.mhz_max / 1000.0)]), 70);
    }
    for name in f.growing.iter().take(3) {
        add(1, trf("{} needs more and more memory", &[name]), tr("It only grew during the last hour. Starting it again gives the memory back."), 6);
    }
    if f.swap_total > 0.0 && f.swap_used / f.swap_total >= 0.9 && f.swapping <= 5e6 {
        add(0, tr("The swap is almost full"), tr("What is in there was not needed for a long time. It gets slow when you use those programs again."), 6);
    }
    if f.killed > 0 {
        add(0, tr("Ubuntu had to close programs"), trf("{} times since the start, because the memory was full.", &[&f.killed.to_string()]), 9);
    }
    if !f.failed.is_empty() {
        add(0, trf("Services that failed: {}", &[&f.failed.len().to_string()]), f.failed.iter().take(3).cloned().collect::<Vec<_>>().join(", "), 8);
    }
    if f.uptime >= 30.0 * 86400.0 {
        add(0, trf("The computer has run for {} days", &[&format!("{:.0}", f.uptime / 86400.0)]), tr("A restart finishes updates and often helps when nothing else does."), 0);
    }
    v.sort_by_key(|r| std::cmp::Reverse(r.level));
    v
}

/// Places that every computer has.
const KNOWN: [&str; 4] = ["/", "/home", "/boot", "/var"];

/// Nothing that tells who the owner is: no names of the computer, accounts, files or addresses.
pub fn report(f: &Facts, c: &Computer, found: &[Reason]) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "Resguard {}  {}", crate::VERSION, history::date_and_clock(history::now()));
    let _ = writeln!(t, "{}, Linux {}\n{}\n{}, {} cores, {} threads\n", c.system, c.kernel, c.model, c.processor, c.cores, c.threads);
    let _ = writeln!(t, "{}", tr("What was found"));
    if found.is_empty() {
        let _ = writeln!(t, "- {}", tr("Nothing slows the computer down now."));
    }
    for r in found {
        // A place can hold the name of the owner.
        let private = f.disks.iter().any(|d| !KNOWN.contains(&d.0.as_str()) && r.title.contains(&d.0));
        // `vpn@place.service`
        let text = if r.page == 8 { r.text.split(", ").map(|n| n.split('@').next().unwrap_or("")).collect::<Vec<_>>().join(", ") } else { r.text.clone() };
        let _ = writeln!(t, "- {}. {text}", if private { tr("Another disk is full") } else { r.title.clone() });
    }
    let _ = writeln!(t, "\n{}", tr("Measured"));
    let mut row = |name: String, value: String| {
        let _ = writeln!(t, "{name}: {value}");
    };
    row(tr("Processor"), format!("{:.0}%, load {:.1}, {:.1} / {:.1} GHz, {}", f.cpu, f.load, f.mhz / 1000.0, f.mhz_max / 1000.0, f.heat.map_or("-".into(), |t| format!("{t:.0} °C"))));
    row(tr("Slowed down by heat"), trf("{} times since the start", &[&f.throttled.to_string()]));
    row(tr("Memory"), format!("{} / {}", size(f.memory_total - f.memory_available), size(f.memory_total)));
    row(tr("Swap"), format!("{} / {}, {}/s", size(f.swap_used), size(f.swap_total), size(f.swapping)));
    row(tr("Waiting in the last minute"), format!("{} {:.0}%, {} {:.0}%, {} {:.0}%", tr("Processor"), f.waiting_cpu, tr("Memory"), f.waiting_memory, tr("Disk"), f.waiting_disk));
    row(tr("Disks"), f.disks.iter().filter(|d| KNOWN.contains(&d.0.as_str())).map(|(p, k, used, _)| format!("{p} {k} {used:.0}%")).collect::<Vec<_>>().join(", "));
    row(tr("Running for"), crate::app::duration(f.uptime));
    row(tr("Most processor time"), f.by_cpu.iter().map(|(n, c)| format!("{n} {c:.2}")).collect::<Vec<_>>().join(", "));
    row(tr("Most memory"), f.by_memory.iter().map(|(n, b)| format!("{n} {}", size(*b))).collect::<Vec<_>>().join(", "));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fine() -> Facts {
        Facts { cpu: 10.0, cores: 8.0, memory_total: 16e9, memory_available: 8e9, swap_total: 4e9, mhz: 1000.0, mhz_max: 4000.0, uptime: 9000.0, ..Facts::default() }
    }

    #[test]
    fn names_the_reason() {
        let titles = |f: &Facts| reasons(f, 95.0).into_iter().map(|r| (r.level, r.title)).collect::<Vec<_>>();
        assert!(titles(&fine()).is_empty(), "nothing to say about a computer that is fine");
        let f = Facts { waiting_memory: 30.0, swapping: 5e7, by_memory: vec![("big".into(), 9e9)], waiting_cpu: 30.0, cpu: 90.0, mhz: 3800.0, ..fine() };
        assert_eq!(titles(&f), [(2, "There is not enough memory".into()), (1, "The processor has too much to do".into())]);
        assert!(reasons(&f, 95.0)[0].text.contains("big 8.4 GB"));
        let f = Facts { by_cpu: vec![("loop".into(), 1.0)], ..fine() };
        assert_eq!(titles(&f), [(0, "loop keeps a core busy".into())]);
        let f = Facts { heat: Some(97.0), disks: vec![("/".into(), "ext4".into(), 97.0, false)], waiting_disk: 60.0, ..fine() };
        assert_eq!(titles(&f).iter().filter(|t| t.0 == 2).count(), 3);
        assert_eq!(titles(&Facts { cpu: 70.0, ..fine() }), [(1, "The processor runs slower than it could".into())]);
    }

    #[test]
    fn the_report_does_not_tell_who_it_is() {
        let f = Facts { disks: vec![("/".into(), "ext4".into(), 50.0, false), ("/media/anna/STICK".into(), "vfat".into(), 99.0, false)], failed: vec!["vpn@anna.service".into()], ..fine() };
        let c = Computer { name: "annas-laptop".into(), system: "Ubuntu".into(), ..Computer::default() };
        let t = report(&f, &c, &reasons(&f, 95.0));
        assert!(t.contains("Ubuntu") && t.contains("ext4 50%"));
        assert!(!t.contains("anna"), "{t}");
    }

    #[test]
    fn adds_the_processes_of_a_program() {
        let v = by_program([("a", 1.0), ("b", 2.5), ("a", 2.0)].into_iter());
        assert_eq!(v, [("a".to_string(), 3.0), ("b".to_string(), 2.5)]);
    }

    #[test]
    fn measures_this_computer() {
        let f = measure(&crate::config::Config::default().processes, 95.0);
        assert!(f.memory_total > f.memory_available && f.cores >= 1.0 && !f.by_memory.is_empty());
    }
}
