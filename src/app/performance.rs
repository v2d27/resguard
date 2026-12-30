//! Overview facts and the Performance page.

use super::charts::{self, GAP, Points, Unit};
use super::{App, duration, model, post, short_duration, update_model};
use crate::act::Act;
use crate::config::Kind;
use crate::connections::{self, Connection, Hop, Port};
use crate::hardware::{self as hw, Computer, Cpu, Details, DiskSpeed, Battery, Drive, Graphics, Interface, Memory, Sensor, Socket, Volume};
use crate::history::{self, History, Row, state_dir};
use crate::i18n::{tr, trf};
use crate::processes::{self, Growth, ProcessSampler};
use crate::sample::{self, size, small_size};
use crate::vitals::{self, CACHED, CPU, MEMORY, READ, RECEIVE, SEND, SWAP, SYSTEM, USER, Values, Vitals, WAIT, WRITE};
use crate::{Api, Cells, ChartView, ConnectionView, Dashboard, Fact, Group, Live, Table, VolumeView};
use slint::ComponentHandle;
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const HOURS: [i64; 5] = [0, 1, 24, 7 * 24, 30 * 24];
/// The live charts show this many seconds.
const LIVE_SECS: i64 = 300;
/// Steps in the charts over a longer time.
const STEPS: usize = 120;

/// Answers of other programs, asked for in the background.
#[derive(Default)]
struct Slow {
    drives: Vec<Drive>,
    volumes: Vec<Volume>,
    arrays: Vec<(String, String, bool)>,
    deleted: Vec<(String, String, u64)>,
    days_until_full: Option<f64>,
    interfaces: Vec<Interface>,
    routes: Vec<(String, String)>,
    dns: Vec<String>,
    ports: Vec<(Socket, String)>,
    not_mounted: Vec<(String, String, String, f64)>,
    connections: Vec<Connection>,
    firewall: Option<bool>,
    graphics: Vec<Graphics>,
    graphics_at: Option<Instant>,
    sensors: Vec<Sensor>,
    batteries: Vec<Battery>,
}

/// Everything that waits for a connection, and its program.
pub fn owners_of_ports() -> Vec<(Socket, String)> {
    let owners = hw::socket_owners();
    let mut ports: Vec<_> = hw::sockets().into_iter().filter(|s| s.state == "LISTEN").collect();
    ports.sort_by_key(|s| (!s.tcp, s.local.rsplit(':').next().and_then(|p| p.parse::<u16>().ok())));
    let owner = |p: &Socket| owners.get(&p.inode).map(|pid| format!("{} ({pid})", name_of(*pid))).unwrap_or_default();
    ports.into_iter().map(|p| { let o = owner(&p); (p, o) }).collect()
}

fn name_of(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string()
}

pub struct Performance {
    vitals: Vitals,
    live: VecDeque<(i64, Values)>,
    pub history: History,
    /// Rows of the chosen time, and the time.
    rows: Vec<Row>,
    span: (i64, i64),
    pub part: i32,
    range: i32,
    details: Details,
    cpu: Cpu,
    memory: Memory,
    speed: HashMap<String, DiskSpeed>,
    slow: Slow,
    slow_at: Option<Instant>,
    /// The part that is asked for now.
    slow_busy: Option<i32>,
    pub computer: Computer,
    pub services: Option<(usize, usize)>,
    pub growth: Growth,
}

impl Default for Performance {
    fn default() -> Self {
        Self {
            vitals: Vitals::default(),
            live: VecDeque::new(),
            history: History::new(state_dir().join("history")),
            rows: vec![],
            span: (0, 0),
            part: 0,
            range: 0,
            details: Details::default(),
            cpu: Cpu::default(),
            memory: Memory::default(),
            speed: HashMap::new(),
            slow: Slow::default(),
            slow_at: None,
            slow_busy: None,
            computer: hw::computer(),
            services: None,
            growth: Growth::default(),
        }
    }
}

pub fn fact(name: &str, value: impl Into<String>) -> Fact {
    Fact { name: tr(name).into(), value: value.into().into(), level: 0 }
}

fn alarm(name: &str, value: impl Into<String>, level: i32) -> Fact {
    Fact { level, ..fact(name, value) }
}

pub fn cells(a: impl Into<String>, b: impl Into<String>, c: impl Into<String>, d: impl Into<String>) -> Cells {
    Cells { a: a.into().into(), b: b.into().into(), c: c.into().into(), d: d.into().into() }
}

pub fn table(heading: &str, help: &str, head: [&str; 4], rows: Vec<Cells>) -> Table {
    let t = |s: &str| if s.is_empty() { String::new() } else { tr(s) };
    Table { heading: tr(heading).into(), help: t(help).into(), head: cells(t(head[0]), t(head[1]), t(head[2]), t(head[3])), rows: model(rows) }
}

fn group(heading: String, help: String, facts: Vec<Fact>) -> Group {
    Group { heading: heading.into(), help: help.into(), facts: model(facts) }
}

fn per_second(v: f64) -> String {
    trf("{} per second", &[&if v >= 10_000.0 { format!("{:.0}k", v / 1000.0) } else { format!("{v:.0}") }])
}

fn speed(v: f64) -> String {
    charts::text(v as f32, Unit::Speed)
}

/// Names of the kernel for the parts of a computer.
fn chip_name(chip: &str) -> String {
    match chip {
        "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" => tr("Processor"),
        "nvme" => "SSD (NVMe)".into(),
        "drivetemp" => tr("Disk"),
        "amdgpu" | "radeon" | "nouveau" | "i915" | "xe" => tr("Graphics card"),
        "acpitz" => tr("Main board"),
        c if c.starts_with("pch_") => tr("Main board"),
        c if c.starts_with("iwlwifi") => tr("Wi-Fi"),
        c if c.starts_with("BAT") => tr("Battery"),
        _ => tr("Other sensors"),
    }
}

fn graphics_facts(g: &Graphics) -> Group {
    let busy = match (g.busy, g.slept) {
        (Some(b), _) => format!("{b:.0}%"),
        // The second look tells it.
        (None, Some(_)) => "…".into(),
        _ => tr("Not available"),
    };
    let mut f = vec![fact("Busy", busy)];
    f.extend(g.mhz.map(|(now, most)| fact("Speed now", format!("{now:.0} / {most:.0} MHz"))));
    f.push(g.memory.map_or(fact("Own memory", tr("Uses the one of the computer")), |(used, all)| fact("Own memory", trf("{} of {}", &[&size(used), &size(all)]))));
    f.extend(g.heat.map(|t| alarm("Temperature", format!("{t:.0} °C"), heat(t))));
    f.extend(g.watt.map(|w| fact("Power", format!("{w:.0} W"))));
    f.push(fact("Screens", if g.screens.is_empty() { tr("None") } else { g.screens.join(", ") }));
    group(g.name.clone(), String::new(), f)
}

fn heat(t: f64) -> i32 {
    if t >= 95.0 { 2 } else if t >= 85.0 { 1 } else { 0 }
}

impl Performance {
    /// 30 days are some megabytes. They are read again when the page opens.
    pub fn forget_rows(&mut self) {
        self.rows = vec![];
        self.slow = Slow::default();
    }

    /// Something was changed: the answers of other programs are old.
    pub fn look_again(&mut self) {
        self.slow_at = None;
    }
}

impl App {
    /// One step for the charts and the stored history. Runs all the time, so it must stay cheap.
    pub(super) fn measure_vitals(&mut self) {
        let p = &mut self.performance;
        let v = p.vitals.read(&self.sampler.stat, &self.sampler.info, sample::disk("/").percent as f32, [self.sampler.network.received, self.sampler.network.sent]);
        let now = history::now();
        p.live.push_back((now, v));
        while p.live.front().is_some_and(|(t, _)| *t < now - LIVE_SECS) {
            p.live.pop_front();
        }
        // The first look has nothing to compare with.
        if self.config.history.enabled && p.live.len() > 1 {
            p.history.add(now, &v, self.config.history.keep_days);
        }
        if p.growth.is_due() {
            let list = ProcessSampler::default().read(&self.config.processes, self.sampler.mem_total, false);
            p.growth.add(&list);
        }
        if self.seen_tab() == Some(7) {
            let (cpu, memory, speed) = self.performance.details.read();
            (self.performance.cpu, self.performance.memory, self.performance.speed) = (cpu, memory, speed);
            if self.performance.part < 2 {
                self.read_processes();
            }
        }
    }

    pub(super) fn latest_vitals(&self) -> Values {
        self.performance.live.back().map(|(_, v)| *v).unwrap_or_default()
    }

    pub(super) fn open_performance(&mut self) {
        self.performance.details.read();
        self.performance.slow_at = None;
        self.load_range();
        self.ask_slow();
    }

    fn load_range(&mut self) {
        let p = &mut self.performance;
        let hours = HOURS[p.range.clamp(0, 4) as usize];
        p.span = (history::now() - hours * 3600, history::now());
        p.rows = if hours > 0 { p.history.load(p.span.0, p.span.1) } else { vec![] };
    }

    /// Everything that needs other programs or a look at all processes.
    fn ask_slow(&mut self) {
        let part = self.performance.part;
        // Numbers of sensors change all the time and are cheap to read.
        let pause = if part > 3 { 2.5 } else { 15.0 };
        if part < 2 || self.performance.slow_busy == Some(part) || self.performance.slow_at.is_some_and(|t| t.elapsed().as_secs_f64() < pause) {
            return;
        }
        (self.performance.slow_at, self.performance.slow_busy) = (Some(Instant::now()), Some(part));
        let old = &self.performance.slow;
        let before = old.graphics_at.map(|t| (old.graphics.iter().map(|g| g.slept).collect(), t));
        std::thread::spawn(move || {
            let mut s = Slow::default();
            if part == 2 {
                s.drives = hw::drives();
                s.volumes = hw::volumes();
                s.not_mounted = hw::not_mounted();
                s.arrays = hw::arrays();
                s.deleted = hw::deleted_but_open().into_iter().take(10).map(|(pid, f, n)| (format!("{} ({pid})", name_of(pid)), f, n)).collect();
                let now = history::now();
                s.days_until_full = history::days_until_full(&History::new(state_dir().join("history")).load(now - 30 * 86400, now));
            } else if part == 4 {
                s.graphics = hw::graphics(before);
                s.graphics_at = Some(Instant::now());
            } else if part == 5 {
                s.sensors = hw::all_sensors();
                s.batteries = hw::batteries();
            } else {
                s.interfaces = hw::interfaces();
                s.connections = connections::list();
                s.firewall = connections::firewall();
                s.routes = hw::routes();
                s.dns = hw::dns();
                s.ports = owners_of_ports();
            }
            post(move |a| {
                // Another part was opened in the meantime.
                if a.performance.part == part {
                    (a.performance.slow, a.performance.slow_busy) = (s, None);
                    a.show_performance();
                }
            });
        });
    }

    /// The chosen lines, live or from the stored history.
    fn points(&self, lines: &[(&str, usize)]) -> Points {
        let p = &self.performance;
        let names = lines.iter().map(|(n, _)| tr(n)).collect();
        if p.range == 0 {
            // Right-aligned: a chart that has just started grows from the right side.
            let step = self.config.general.window_refresh_secs.max(1.0) as i64;
            let blank = ((LIVE_SECS / step) as usize).saturating_sub(p.live.len());
            let fill = |v: Vec<f32>| std::iter::repeat_n(GAP, blank).chain(v).collect();
            return Points {
                times: std::iter::repeat_n(0, blank).chain(p.live.iter().map(|(t, _)| *t)).collect(),
                names,
                values: lines.iter().map(|(_, i)| fill(p.live.iter().map(|(_, v)| v[*i]).collect())).collect(),
            };
        }
        let (from, to) = p.span;
        // Not more steps than minutes.
        let n = STEPS.min(((to - from) / 60) as usize).max(2);
        let steps = history::steps(&p.rows, from, to, n);
        Points {
            times: (0..n as i64).map(|i| from + (to - from) * i / (n as i64 - 1)).collect(),
            names,
            values: lines.iter().map(|(_, i)| steps.iter().map(|s| s.map_or(GAP, |s| s[*i])).collect()).collect(),
        }
    }

    fn levels(&self, kind: Kind) -> Option<(f64, f64)> {
        self.config.metrics.0.iter().find(|m| m.kind == kind && m.alert).map(|m| (m.warn, m.critical))
    }

    pub(super) fn show_performance(&mut self) {
        if self.tab() != Some(7) {
            return;
        }
        // The stored history gets a new line every minute.
        if self.performance.range > 0 && history::now() - self.performance.span.1 >= 60 {
            self.load_range();
        }
        self.ask_slow();
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let p = &self.performance;
        let (mut groups, mut tables, mut volumes): (Vec<Group>, Vec<Table>, Vec<VolumeView>) = (vec![], vec![], vec![]);
        let chart = |id, heading: &str, lines: &[(&str, usize)], unit, levels| charts::view(id, tr(heading), self.points(lines), unit, levels);
        let views: Vec<ChartView> = match p.part {
            0 => {
                let lines: &[(&str, usize)] = if p.range == 0 {
                    &[("Programs", USER), ("System", SYSTEM), ("Waiting for the disk", WAIT)]
                } else {
                    &[("Average", CPU), ("Highest", history::CPU_PEAK)]
                };
                groups.push(self.cpu_facts());
                tables.push(self.top_processes(true));
                vec![chart(1, "Processor use", lines, Unit::Percent, self.levels(Kind::Cpu))]
            }
            1 => {
                groups.extend(self.memory_facts());
                tables.push(self.top_processes(false));
                vec![chart(1, "Memory use", &[("In use", MEMORY), ("File cache", CACHED), ("Swap", SWAP)], Unit::Percent, self.levels(Kind::Memory))]
            }
            2 => {
                volumes = self.volume_views();
                groups.extend(self.disk_facts());
                if !p.slow.deleted.is_empty() {
                    let rows = p.slow.deleted.iter().map(|(who, file, n)| cells(file.as_str(), who.as_str(), "", size(*n as f64))).collect();
                    tables.push(table("Deleted files that are still open", "Their space only comes back when the program ends.", ["File", "Program", "", "Size"], rows));
                }
                vec![chart(1, "Disk traffic", &[("Read", READ), ("Write", WRITE)], Unit::Speed, None),
                    chart(2, "Space in use on the main disk", &[("In use", vitals::DISK)], Unit::Percent, self.levels(Kind::Disk))]
            }
            4 => {
                groups = p.slow.graphics.iter().map(graphics_facts).collect();
                vec![]
            }
            5 => {
                groups = self.sensor_facts();
                vec![]
            }
            _ => {
                groups.extend(self.network_facts());
                let kind = |c: &Connection| match c.kind.as_str() { "ethernet" => tr("Cable"), "wireless" => tr("Wi-Fi"), "vpn" | "wireguard" => "VPN".into(), k => k.to_string() };
                let views = p.slow.connections.iter().take(30).map(|c| ConnectionView {
                    id: c.id.as_str().into(), name: c.name.as_str().into(), active: c.active,
                    detail: if c.active { format!("{}, {}, {}", kind(c), c.device, tr("on")) } else { kind(c) }.into(),
                }).collect();
                update_model(&live.get_connections(), views, |m| live.set_connections(m));
                live.set_firewall(p.slow.firewall.map_or(0, |on| 1 + on as i32));
                let rows = p.slow.ports.iter().map(|(s, who)| cells(s.local.as_str(), who.as_str(), if s.tcp { "TCP" } else { "UDP" }, "")).collect();
                tables.push(table("Open ports", "Programs that wait for connections. A name is only known for your own programs. 127.0.0.1 can only be reached from this computer.",
                    ["Address", "Program", "Type", ""], rows));
                let rows = p.slow.routes.iter().map(|(to, way)| cells(to.as_str(), way.as_str(), "", "")).collect();
                tables.push(table("Routes", "", ["To", "Way", "", ""], rows));
                vec![chart(1, "Network traffic", &[("Received", RECEIVE), ("Sent", SEND)], Unit::Speed, None)]
            }
        };
        update_model(&live.get_charts(), views, |m| live.set_charts(m));
        let cores = if p.part == 0 { p.cpu.cores.clone() } else { vec![] };
        update_model(&live.get_cores(), cores, |m| live.set_cores(m));
        update_model(&live.get_groups(), groups, |m| live.set_groups(m));
        update_model(&live.get_volumes(), volumes, |m| live.set_volumes(m));
        update_model(&live.get_tables(), tables, |m| live.set_tables(m));
    }

    fn cpu_facts(&self) -> Group {
        let (c, pc) = (&self.performance.cpu, &self.performance.computer);
        let mut f = vec![
            fact("Speed now", if c.mhz > 0.0 { format!("{:.1} / {:.1} GHz", c.mhz / 1000.0, c.mhz_max / 1000.0) } else { tr("Not available") }),
            c.temperature.map_or(fact("Temperature", tr("Not available")), |t| alarm("Temperature", format!("{t:.0} °C"), heat(t))),
            alarm("Slowed down by heat", trf("{} times since the start", &[&c.throttled.to_string()]), 0),
            fact("Load (1, 5, 15 minutes)", format!("{:.2}   {:.2}   {:.2}", c.load[0], c.load[1], c.load[2])),
            fact("Programs waiting for the processor", trf("{} of the time", &[&format!("{:.0}%", c.waiting)])),
            fact("Task switches", per_second(c.switches)),
            fact("Interrupts", per_second(c.interrupts)),
        ];
        if c.stolen > 0.5 {
            f.push(fact("Taken by the host computer", format!("{:.0}%", c.stolen)));
        }
        let (_, fans) = hw::sensors();
        f.extend(fans.iter().map(|(n, v)| Fact { name: trf("Fan {}", &[n]).into(), value: format!("{v:.0} rpm").into(), level: 0 }));
        group(pc.processor.clone(), trf("{} cores, {} threads", &[&pc.cores.to_string(), &pc.threads.to_string()]), f)
    }

    fn sensor_facts(&self) -> Vec<Group> {
        let s = &self.performance.slow;
        let mut g: Vec<Group> = s.batteries.iter().map(|b| {
            let health = b.health.map_or(fact("Holds of a new one", tr("Not available")), |h| alarm("Holds of a new one", format!("{h:.0}%"), (h < 60.0) as i32));
            let state = match b.state.as_str() { "Charging" => tr("Charging"), "Discharging" => tr("In use"), "Full" => tr("Full"), _ => tr("Not charging") };
            let mut f = vec![fact("Charge", format!("{:.0}%", b.percent)), fact("State", state), health];
            f.extend(b.charges.map(|n| fact("Charged so far", trf("{} times", &[&n.to_string()]))));
            group(tr("Battery"), b.name.clone(), f)
        }).collect();
        for chip in s.sensors.chunk_by(|a, b| a.chip == b.chip) {
            let facts = chip.iter().take(60).map(|x| {
                let value = match x.unit {
                    hw::Unit::Heat => format!("{:.0} °C", x.value),
                    hw::Unit::Speed => format!("{:.0} rpm", x.value),
                    hw::Unit::Volt => format!("{:.2} V", x.value),
                    hw::Unit::Watt => format!("{:.1} W", x.value),
                    hw::Unit::Ampere => format!("{:.2} A", x.value),
                };
                Fact { name: x.name.as_str().into(), value: value.into(), level: x.high.is_some_and(|h| x.value >= h) as i32 }
            });
            g.push(group(chip_name(&chip[0].chip), chip[0].chip.clone(), facts.collect()));
        }
        g
    }

    fn memory_facts(&self) -> [Group; 2] {
        let m = &self.performance.memory;
        let s = |b: u64| size(b as f64);
        let swapped = m.swap_total - m.swap_free.min(m.swap_total);
        [
            group(tr("Memory"), String::new(), vec![
                fact("In use", s(m.total.saturating_sub(m.available))),
                fact("Available for programs", s(m.available)),
                fact("Built in", s(m.total)),
                fact("Completely unused", s(m.free)),
                fact("File cache", s(m.cached)),
                fact("Buffers", s(m.buffers)),
                fact("Shared between programs", s(m.shared)),
                fact("Programs waiting for memory", trf("{} of the time", &[&format!("{:.0}%", m.waiting)])),
                match hw::memory_errors() {
                    Some((repaired, not)) => alarm("Memory errors", trf("{} repaired, {} not repaired", &[&repaired.to_string(), &not.to_string()]), if not > 0 { 2 } else { (repaired > 0) as i32 }),
                    None => fact("Memory errors", tr("This memory has no check (ECC)")),
                },
                alarm("Programs closed by Ubuntu", trf("{} since the start", &[&m.killed.to_string()]), (m.killed > 0) as i32),
            ]),
            group(tr("Swap"), tr("Disk space used as memory. Steady traffic here makes the computer slow."), vec![
                fact("In use", trf("{} of {}", &[&s(swapped), &s(m.swap_total)])),
                fact("Read back", speed(m.swap_in)),
                fact("Moved out", speed(m.swap_out)),
                fact("Page faults", per_second(m.faults)),
                fact("Page faults from the disk", per_second(m.disk_faults)),
            ]),
        ]
    }

    fn top_processes(&self, cpu: bool) -> Table {
        let mut list: Vec<_> = self.processes.iter().filter(|p| p.mine).collect();
        list.sort_by(|a, b| if cpu { b.cores.total_cmp(&a.cores) } else { b.memory.cmp(&a.memory) });
        let rows = list.into_iter().take(5).map(|p| {
            let value = if cpu { format!("{:.0}%", p.cores / self.sampler.cores * 100.0) } else { size(p.memory as f64) };
            cells(format!("{} ({})", processes::full_name(p), p.id.pid), processes::part_of(p.id.pid, &self.config.general.app_names).map(|n| tr(&n)).unwrap_or_default(), short_duration(p.age_secs), value)
        });
        table(if cpu { "My processes that use the most processor time" } else { "My processes that use the most memory" }, "",
            ["Process", "App", "Duration", if cpu { "Processor" } else { "Memory" }], rows.collect())
    }

    fn volume_views(&self) -> Vec<VolumeView> {
        let s = &self.performance.slow;
        let (warn, critical) = self.levels(Kind::Disk).unwrap_or((85.0, 95.0));
        s.volumes.iter().map(|v| {
            let worst = v.percent.max(v.inodes);
            let level = if worst >= critical || v.read_only { 2 } else if worst >= warn { 1 } else { 0 };
            let mut note = vec![];
            if v.read_only {
                note.push(tr("Read only: nothing can be saved here. This can be a sign of a disk error."));
            }
            if v.inodes >= warn {
                note.push(trf("{} of the possible number of files is used.", &[&format!("{:.0}%", v.inodes)]));
            }
            if v.path == "/" && let Some(d) = s.days_until_full {
                note.push(trf("Full in about {} days when it goes on like in the last weeks.", &[&format!("{d:.0}")]));
            }
            VolumeView {
                name: v.path.as_str().into(),
                detail: trf("{}, {}, files: {} of the possible number", &[&v.source, &v.kind, &format!("{:.0}%", v.inodes)]).into(),
                value: trf("{} of {}", &[&size(v.used), &size(v.size)]).into(),
                percent: v.percent as f32,
                level,
                note: note.join(" ").into(),
                action: hw::can_unmount(&v.path) as i32,
                device: format!("/dev/{}", v.source).into(),
            }
        }).chain(s.not_mounted.iter().map(|(device, name, kind, bytes)| VolumeView {
            name: name.as_str().into(),
            detail: format!("{}, {kind}, {}", device.trim_start_matches("/dev/"), tr("not mounted")).into(),
            value: size(*bytes).into(),
            action: 2,
            device: device.as_str().into(),
            ..VolumeView::default()
        })).collect()
    }

    fn disk_facts(&self) -> Vec<Group> {
        let p = &self.performance;
        let mut g: Vec<Group> = p.slow.drives.iter().map(|d| {
            let v = p.speed.get(&d.device).cloned().unwrap_or_default();
            let mut f = vec![
                match d.healthy {
                    Some(true) => fact("Health", tr("Good")),
                    Some(false) => alarm("Health", tr("The disk reports a problem. Save your files now."), 2),
                    None => fact("Health", tr("The disk does not tell")),
                },
                d.temperature.map_or(fact("Temperature", tr("Not available")), |t| alarm("Temperature", format!("{t:.0} °C"), (t >= 70.0) as i32)),
                fact("Running for", d.hours.map_or(tr("Not available"), |h| trf("{} hours", &[&h.to_string()]))),
                fact("Read", trf("{}, {} requests", &[&speed(v.read), &per_second(v.reads)])),
                fact("Write", trf("{}, {} requests", &[&speed(v.write), &per_second(v.writes)])),
                fact("Busy", trf("{} of the time", &[&format!("{:.0}%", v.busy)])),
                fact("Time for one request", format!("{:.1} ms", v.latency_ms)),
            ];
            if !d.serial.is_empty() {
                f.push(fact("Serial number", d.serial.as_str()));
            }
            let kind = if d.spins { tr("Hard disk") } else { "SSD".into() };
            group(d.model.clone(), format!("{}, {kind}, {}", d.device, size(d.size as f64)), f)
        }).collect();
        if !p.slow.arrays.is_empty() {
            let facts = p.slow.arrays.iter().map(|(n, state, ok)| Fact { name: n.into(), value: state.into(), level: if *ok { 0 } else { 2 } });
            g.push(group("RAID, LVM, ZFS".into(), String::new(), facts.collect()));
        }
        g
    }

    fn network_facts(&self) -> Vec<Group> {
        let s = &self.performance.slow;
        let sockets = hw::sockets();
        let states = hw::by_state(&sockets);
        let count = |k: &str| states.get(k).copied().unwrap_or(0).to_string();
        let mut f = vec![
            fact("Router", s.routes.iter().find(|(to, _)| to == "default").map_or(tr("Not connected"), |(_, w)| w.clone())),
            fact("Name servers (DNS)", if s.dns.is_empty() { tr("Not available") } else { s.dns.join(", ") }),
            fact("Connections now", count("ESTABLISHED")),
            fact("Waiting to be closed", format!("{} + {}", count("TIME_WAIT"), count("CLOSE_WAIT"))),
            fact("UDP ports", sockets.iter().filter(|s| !s.tcp).count().to_string()),
        ];
        if let Some((n, max)) = hw::tracked() {
            f.push(alarm("Tracked by the firewall", trf("{} of {}", &[&n.to_string(), &max.to_string()]), (n > max * 0.8) as i32));
        }
        let mut g = vec![group(tr("Connections"), String::new(), f)];
        let now = vitals::net();
        // Containers bring many interfaces that nobody looks for one by one.
        for i in s.interfaces.iter().filter(|i| i.hardware || (i.up && !i.name.starts_with("veth"))) {
            let c = now.get(&i.name).unwrap_or(&i.counters);
            let both = |a: u64, b: u64| format!("{a} / {b}");
            let mut help = if i.up { tr("Connected") } else { tr("Not connected") };
            if let Some(m) = i.mbit.filter(|_| i.up && i.hardware) {
                help += &format!(", {m:.0} Mbit/s");
            }
            let mut facts = vec![
                fact("Received since the start", small_size(c.received as f64)),
                fact("Sent since the start", small_size(c.sent as f64)),
                fact("Packets received / sent", both(c.received_packets, c.sent_packets)),
                alarm("Errors received / sent", both(c.receive_errors, c.send_errors), (c.receive_errors + c.send_errors > 0) as i32),
                fact("Dropped received / sent", both(c.receive_drops, c.send_drops)),
                fact("Hardware address (MAC)", i.mac.as_str()),
            ];
            facts.extend(i.addresses.iter().map(|a| fact("IP address", a.as_str())));
            g.push(group(i.name.clone(), help, facts));
        }
        g
    }

    fn test_connection(&mut self) {
        let Some(w) = &self.window else { return };
        w.global::<Live>().set_testing(true);
        std::thread::spawn(|| {
            let answer = |r: Option<(f64, Option<f64>)>| match r {
                Some((lost, Some(ms))) => (trf("{} ms, {} lost", &[&format!("{ms:.1}"), &format!("{lost:.0}%")]), (lost > 0.0) as i32),
                _ => (tr("No answer"), 2),
            };
            let router = hw::gateway();
            // Both are run by Ubuntu, for exactly this purpose.
            const NAME: &str = "connectivity-check.ubuntu.com";
            let (a, b, c) = std::thread::scope(|s| {
                let a = s.spawn(|| router.as_deref().and_then(hw::ping));
                let b = s.spawn(|| hw::ping(NAME));
                let c = s.spawn(|| hw::lookup(NAME));
                (a.join().ok().flatten(), b.join().ok().flatten(), c.join().ok().flatten())
            });
            post(move |app| {
                let Some(w) = &app.window else { return };
                let (a, la) = answer(a);
                let (b, lb) = answer(b);
                let c = c.map_or((tr("No answer"), 2), |ms| (format!("{ms:.0} ms"), (ms > 500.0) as i32));
                let live = w.global::<Live>();
                live.set_test_result(model(vec![alarm("Router", a, la), alarm("Internet", b, lb), alarm("Looking up a name (DNS)", c.0, c.1)]));
                live.set_testing(false);
            });
        });
    }

    fn trace(&mut self, host: &str) {
        let (Some(w), host) = (&self.window, host.trim().to_string()) else { return };
        if !connections::is_host(&host) {
            return self.say(&tr("Type a name or an address first."), true);
        }
        let live = w.global::<Live>();
        live.set_way_busy(true);
        live.set_port_result(tr("Asking every computer on the way. This takes some seconds.").into());
        live.set_port_level(0);
        std::thread::spawn(move || {
            let r = connections::trace(&host);
            post(move |a| {
                let Some(w) = &a.window else { return };
                let live = w.global::<Live>();
                live.set_way_busy(false);
                let row = |h: &Hop| cells(format!("{}   {}", h.number, if h.host.is_empty() { tr("Does not answer") } else { h.host.clone() }), "",
                    if h.host.is_empty() { String::new() } else { format!("{:.0}%", h.lost) }, if h.host.is_empty() { String::new() } else { format!("{:.1} ms", h.ms) });
                match r {
                    Ok(hops) => {
                        let last = hops.iter().rposition(|h| !h.host.is_empty()).map_or(0, |i| i + 1);
                        // Behind the last answer there are only more questions.
                        let rows = hops.iter().take(last.max(1) + 1).map(row).collect();
                        let mut t = table("", "A computer that does not answer in between is normal.", ["Computer", "", "Lost", "Time"], rows);
                        t.heading = trf("The way to {}", &[&host]).into();
                        live.set_way(model(vec![t]));
                        live.set_port_result("".into());
                    }
                    Err(e) => {
                        live.set_port_result(super::first_line(&e).into());
                        live.set_port_level(2);
                    }
                }
            });
        });
    }

    fn try_port(&mut self, host: &str, port: &str) {
        let (Some(w), host) = (&self.window, host.trim().to_string()) else { return };
        let Some(port) = port.trim().parse::<u16>().ok().filter(|p| *p > 0 && connections::is_host(&host)) else {
            return self.say(&tr("Type a name or an address, and a port from 1 to 65535."), true);
        };
        let live = w.global::<Live>();
        live.set_way_busy(true);
        live.set_port_result(tr("Testing…").into());
        live.set_port_level(0);
        std::thread::spawn(move || {
            let r = connections::try_port(&host, port);
            post(move |a| {
                let Some(w) = &a.window else { return };
                let place = format!("{host}:{port}");
                let (text, level) = match r {
                    Port::Open(ms) => (trf("{} is open. It answered after {} ms.", &[&place, &format!("{ms:.0}")]), 0),
                    Port::Refused => (trf("{} is closed. The computer answers, but no program waits there.", &[&place]), 1),
                    Port::NoAnswer => (trf("{} does not answer. The computer is off, or a firewall is in between.", &[&place]), 2),
                    Port::UnknownName => (trf("Nobody knows the name {}.", &[&host]), 2),
                };
                let live = w.global::<Live>();
                live.set_way_busy(false);
                live.set_port_result(text.into());
                live.set_port_level(level);
            });
        });
    }

    fn firewall_rules(&mut self) {
        std::thread::spawn(|| {
            let r = crate::system::ask_admin("ufw status verbose");
            post(move |a| match r {
                Ok(t) => {
                    if let Some(w) = &a.window {
                        w.global::<Live>().set_firewall_rules(t.trim().into());
                    }
                }
                Err(e) => a.say(super::first_line(&e), true),
            });
        });
    }

    // ---- overview ----

    pub(super) fn show_computer(&self, w: &Dashboard) {
        let (p, c) = (&self.performance, &self.performance.computer);
        let live = w.global::<Live>();
        let count = std::fs::read_dir("/proc").into_iter().flatten().flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit())).count();
        let services = p.services.map_or("…".into(), |(run, bad)| trf("{} running, {} failed", &[&run.to_string(), &bad.to_string()]));
        let bad = p.services.map_or(0, |(_, bad)| bad as i32);
        let facts = vec![
            fact("Name", c.name.as_str()),
            fact("System", c.system.as_str()),
            fact("Kernel", c.kernel.as_str()),
            fact("Model", c.model.as_str()),
            fact("Processor", c.processor.as_str()),
            fact("Memory", size(self.sampler.mem_total as f64)),
            fact("Running for", duration(hw::uptime())),
            fact("Processes", count.to_string()),
            alarm("Services", services, (bad > 0) as i32),
        ];
        update_model(&live.get_computer(), facts, |m| live.set_computer(m));
        live.set_failed_services(bad);
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_outline(|v, w, h, top, filled| charts::outline(&v, w, h, top, filled));
    api.on_point(charts::point);
    api.on_performance(|part, range| {
        post(move |a| {
            (a.performance.part, a.performance.range) = (part, range);
            a.open_performance();
            if part < 2 {
                a.read_processes();
            }
            a.show_performance();
        });
    });
    api.on_test_connection(|| post(App::test_connection));
    api.on_trace(|host| post(move |a| a.trace(&host)));
    api.on_try_port(|host, port| post(move |a| a.try_port(&host, &port)));
    api.on_firewall_rules(|| post(App::firewall_rules));
    api.on_firewall(|on| post(move |a| a.propose(Act::Firewall { on })));
    api.on_connection(|id, on| post(move |a| {
        if let Some(c) = a.performance.slow.connections.iter().find(|c| c.id == *id) {
            let (id, name) = (c.id.clone(), c.name.clone());
            a.propose(if on { Act::Connect { id, name } } else { Act::Disconnect { id, name } });
        }
    }));
    api.on_mount(|device, on| post(move |a| {
        let (s, device) = (&a.performance.slow, device.to_string());
        let mounted = s.volumes.iter().find(|v| format!("/dev/{}", v.source) == device && hw::can_unmount(&v.path));
        let act = match (on, mounted, s.not_mounted.iter().find(|p| p.0 == device)) {
            (true, _, Some(p)) => Act::Mount { name: p.1.clone(), device },
            (false, Some(v), _) => Act::Unmount { name: v.path.clone(), device },
            _ => return,
        };
        a.propose(act);
    }));
    api.on_export_history(|json| {
        post(move |a| {
            let ending = if json { "json" } else { "csv" };
            a.export("usage", ending, move |path| History::new(state_dir().join("history")).export(path, json).map(|_| ()));
        });
    });
}
