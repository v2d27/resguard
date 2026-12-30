//! Details of processor, memory, disks and network for the Performance page.

use crate::units::run;
use crate::vitals::{self, CpuTimes, DiskCounters, NetCounters, meminfo};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{read_dir, read_to_string};
use std::sync::Mutex;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn text(path: impl AsRef<Path>) -> String {
    read_to_string(path).unwrap_or_default().trim().to_string()
}

fn number(path: impl AsRef<Path>) -> Option<f64> {
    text(path).parse().ok()
}

fn waited(what: &str, time: &str) -> f64 {
    let t = text(format!("/proc/pressure/{what}"));
    let some = t.lines().find(|l| l.starts_with("some ")).unwrap_or("");
    some.split(' ').find_map(|w| w.strip_prefix(time)?.parse().ok()).unwrap_or(0.0)
}

/// Share of the last 10 seconds in which something had to wait.
fn pressure(what: &str) -> f64 {
    waited(what, "avg10=")
}

pub fn pressure_minute(what: &str) -> f64 {
    waited(what, "avg60=")
}

fn counter(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
        .and_then(|v| v.split(' ').next()?.trim().parse().ok())
        .unwrap_or(0)
}

/// Temperatures and fans: chip, label, value.
pub fn sensors() -> (Vec<(String, String, f64)>, Vec<(String, f64)>) {
    let (mut heat, mut fans) = (vec![], vec![]);
    for d in read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()) {
        let chip = text(d.join("name"));
        for f in read_dir(&d).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()) {
            let Some(base) = f.strip_suffix("_input") else { continue };
            let Some(v) = number(d.join(&f)) else { continue };
            let label = text(d.join(format!("{base}_label")));
            if base.starts_with("temp") {
                heat.push((chip.clone(), label, v / 1000.0));
            } else if base.starts_with("fan") {
                fans.push((if label.is_empty() { chip.clone() } else { label }, v));
            }
        }
    }
    (heat, fans)
}

const PROCESSOR_CHIPS: [&str; 4] = ["coretemp", "k10temp", "zenpower", "cpu_thermal"];

fn cpu_temperature() -> Option<f64> {
    let (heat, _) = sensors();
    heat.iter().filter(|(c, ..)| PROCESSOR_CHIPS.contains(&c.as_str())).map(|(.., v)| *v).max_by(f64::total_cmp)
}

/// Files with the temperatures of the processor.
pub fn processor_heat_files() -> Vec<PathBuf> {
    let chips = read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()).filter(|d| PROCESSOR_CHIPS.contains(&text(d.join("name")).as_str()));
    let all: Vec<PathBuf> = chips.flat_map(|d| read_dir(d).into_iter().flatten().flatten().map(|e| e.path()))
        .filter(|f| f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("temp") && n.ends_with("_input"))).collect();
    // One of them is the whole package, which is as hot as its hottest core.
    let label = |f: &PathBuf| text(f.to_string_lossy().replace("_input", "_label"));
    let whole: Vec<PathBuf> = all.iter().filter(|f| ["Package id", "Tctl", "Tdie"].iter().any(|n| label(f).starts_with(n))).cloned().collect();
    if whole.is_empty() { all } else { whole }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Unit {
    Heat,
    Speed,
    Volt,
    Watt,
    Ampere,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sensor {
    pub chip: String,
    pub name: String,
    pub unit: Unit,
    pub value: f64,
    /// Where the maker warns, and where the part turns itself off.
    pub high: Option<f64>,
}

/// Every sensor of the computer.
pub fn all_sensors() -> Vec<Sensor> {
    let mut v = vec![];
    for d in read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()) {
        let chip = text(d.join("name"));
        for f in read_dir(&d).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()) {
            let Some(base) = f.strip_suffix("_input").or_else(|| f.strip_suffix("_average")) else { continue };
            let (unit, by) = match base.trim_end_matches(|c: char| c.is_ascii_digit()) {
                "temp" => (Unit::Heat, 1e3),
                "fan" => (Unit::Speed, 1.0),
                "in" => (Unit::Volt, 1e3),
                "power" => (Unit::Watt, 1e6),
                "curr" => (Unit::Ampere, 1e3),
                _ => continue,
            };
            let Some(value) = number(d.join(&f)) else { continue };
            let label = text(d.join(format!("{base}_label")));
            let high = ["_max", "_crit"].iter().filter_map(|k| number(d.join(format!("{base}{k}")))).map(|x| x / by).find(|x| *x > 0.0 && unit == Unit::Heat);
            v.push(Sensor { chip: chip.clone(), name: if label.is_empty() { base.to_string() } else { label }, unit, value: value / by, high });
        }
    }
    v.sort_by(|a, b| (&a.chip, natural(&a.name)).cmp(&(&b.chip, natural(&b.name))));
    v
}

/// "Core 10" behind "Core 9".
fn natural(s: &str) -> (String, u32) {
    let name = s.trim_end_matches(|c: char| c.is_ascii_digit());
    (name.to_string(), s[name.len()..].parse().unwrap_or(0))
}

#[derive(Clone, Debug, Default)]
pub struct Graphics {
    pub name: String,
    pub busy: Option<f64>,
    /// Used and built in, bytes.
    pub memory: Option<(f64, f64)>,
    pub mhz: Option<(f64, f64)>,
    pub heat: Option<f64>,
    pub watt: Option<f64>,
    pub screens: Vec<String>,
    /// Time that the card has slept so far, in ms.
    pub slept: Option<f64>,
}

/// Asked for once, it does not change.
fn card_name(address: &str) -> Option<String> {
    static KNOWN: Mutex<BTreeMap<String, Option<String>>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().ok()?;
    known.entry(address.into()).or_insert_with(|| run("lspci", &["-mm", "-s", address]).ok().and_then(|t| parse_card(&t))).clone()
}

/// `00:02.0 "VGA compatible controller" "Intel Corporation" "UHD Graphics 630" -r03 …`
fn parse_card(t: &str) -> Option<String> {
    let mut quoted = t.lines().next()?.split('"').skip(1).step_by(2).skip(1);
    Some(format!("{} {}", quoted.next()?, quoted.next()?))
}

/// `before`: how long every card had slept at the last look, and when that was.
pub fn graphics(before: Option<(Vec<Option<f64>>, Instant)>) -> Vec<Graphics> {
    let mut cards: Vec<PathBuf> = read_dir("/sys/class/drm").into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.strip_prefix("card").is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit())))).collect();
    cards.sort();
    cards.iter().enumerate().map(|(i, card)| {
        let device = card.join("device");
        let address = std::fs::canonicalize(&device).ok().and_then(|p| Some(p.file_name()?.to_str()?.to_string())).unwrap_or_default();
        let driver = std::fs::canonicalize(device.join("driver")).ok().and_then(|p| Some(p.file_name()?.to_str()?.to_string())).unwrap_or_default();
        let mut g = Graphics { name: card_name(&address).unwrap_or(driver.clone()), ..Graphics::default() };
        let folder = card.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for s in read_dir(card).into_iter().flatten().flatten() {
            if let Some(n) = s.file_name().to_str().and_then(|n| n.strip_prefix(&format!("{folder}-"))) && text(s.path().join("status")) == "connected" {
                g.screens.push(n.to_string());
            }
        }
        g.screens.sort();
        if driver == "nvidia" {
            return nvidia(&address, g);
        }
        // AMD tells it, Intel only tells how long it slept.
        g.busy = number(device.join("gpu_busy_percent"));
        g.slept = ["gt/gt0/rc6_residency_ms", "power/rc6_residency_ms", "device/tile0/gt0/gtidle/idle_residency_ms"].iter().find_map(|f| number(card.join(f)));
        if let (None, Some(now), Some((old, at))) = (g.busy, g.slept, &before) && let Some(Some(old)) = old.get(i) {
            g.busy = Some((100.0 - (now - old) / (at.elapsed().as_secs_f64() * 10.0)).clamp(0.0, 100.0));
        }
        g.memory = number(device.join("mem_info_vram_used")).zip(number(device.join("mem_info_vram_total")));
        g.mhz = number(card.join("gt_act_freq_mhz")).zip(number(card.join("gt_max_freq_mhz")));
        for h in read_dir(device.join("hwmon")).into_iter().flatten().flatten().map(|e| e.path()) {
            g.heat = g.heat.or_else(|| number(h.join("temp1_input")).map(|t| t / 1e3));
            g.watt = g.watt.or_else(|| ["power1_average", "power1_input"].iter().find_map(|f| number(h.join(f))).map(|w| w / 1e6));
        }
        g
    }).collect()
}

fn nvidia(address: &str, g: Graphics) -> Graphics {
    let ask = "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,clocks.gr,clocks.max.gr";
    run("nvidia-smi", &[ask, "--format=csv,noheader,nounits", "-i", address]).map(|t| parse_nvidia(&t, g.clone())).unwrap_or(g)
}

fn parse_nvidia(t: &str, g: Graphics) -> Graphics {
    let f: Vec<&str> = t.lines().next().unwrap_or("").split(',').map(str::trim).collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok());
    Graphics {
        name: f.first().filter(|n| !n.is_empty()).map_or(g.name.clone(), |n| n.to_string()),
        busy: n(1),
        memory: n(2).zip(n(3)).map(|(a, b)| (a * 1048576.0, b * 1048576.0)),
        heat: n(4),
        watt: n(5),
        mhz: n(6).zip(n(7)),
        ..g
    }
}

/// Errors in the memory that were repaired and that were not. `None`: this memory has no check for errors (ECC).
pub fn memory_errors() -> Option<(u64, u64)> {
    let all: Vec<PathBuf> = read_dir("/sys/devices/system/edac/mc").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("ce_count").exists()).collect();
    let sum = |f: &str| all.iter().filter_map(|p| number(p.join(f))).sum::<f64>() as u64;
    (!all.is_empty()).then(|| (sum("ce_count"), sum("ue_count")))
}

#[derive(Clone, Debug)]
pub struct Battery {
    pub name: String,
    pub percent: f64,
    /// What a full charge holds compared with a new battery, in percent.
    pub health: Option<f64>,
    pub charges: Option<u64>,
    pub state: String,
}

pub fn batteries() -> Vec<Battery> {
    let all = read_dir("/sys/class/power_supply").into_iter().flatten().flatten().map(|e| e.path()).filter(|d| text(d.join("type")) == "Battery");
    all.filter_map(|d| {
        let n = |f: &str| number(d.join(f));
        let full = |k: &str| Some(n(&format!("{k}_full"))? / n(&format!("{k}_full_design")).filter(|v| *v > 0.0)? * 100.0);
        Some(Battery {
            name: [text(d.join("manufacturer")), text(d.join("model_name"))].join(" ").trim().to_string(),
            percent: n("capacity")?,
            health: full("energy").or_else(|| full("charge")),
            charges: n("cycle_count").filter(|c| *c > 0.0).map(|c| c as u64),
            state: text(d.join("status")),
        })
    }).collect()
}

pub fn uptime() -> f64 {
    text("/proc/uptime").split(' ').next().and_then(|t| t.parse().ok()).unwrap_or(0.0)
}

#[derive(Clone, Debug, Default)]
pub struct Computer {
    pub name: String,
    pub system: String,
    pub kernel: String,
    pub processor: String,
    pub cores: usize,
    pub threads: usize,
    pub model: String,
}

pub fn computer() -> Computer {
    let cpu = text("/proc/cpuinfo");
    let field = |k: &str| cpu.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_once(": ")).map(|(_, v)| v.trim().to_string());
    let threads = cpu.lines().filter(|l| l.starts_with("processor")).count();
    let release = text("/etc/os-release");
    let dmi = |f: &str| text(format!("/sys/class/dmi/id/{f}"));
    let cores: HashSet<(String, String)> = read_dir("/sys/devices/system/cpu")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("topology"))
        .filter(|p| p.exists())
        .map(|p| (text(p.join("physical_package_id")), text(p.join("core_id"))))
        .collect();
    Computer {
        name: text("/proc/sys/kernel/hostname"),
        system: release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux").trim_matches('"').into(),
        kernel: text("/proc/sys/kernel/osrelease"),
        processor: field("model name").unwrap_or_default().replace("(R)", "").replace("(TM)", ""),
        cores: cores.len().max(1),
        threads,
        model: format!("{} {}", dmi("sys_vendor"), dmi("product_name")).trim().into(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cpu {
    /// Use of every core in percent.
    pub cores: Vec<f32>,
    /// Time that a virtual machine lost to its host, in percent.
    pub stolen: f32,
    pub load: [f64; 3],
    pub mhz: f64,
    pub mhz_max: f64,
    pub temperature: Option<f64>,
    /// How often the processor slowed itself down because of heat.
    pub throttled: u64,
    pub switches: f64,
    pub interrupts: f64,
    pub waiting: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub free: u64,
    pub cached: u64,
    pub buffers: u64,
    pub shared: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    /// Bytes per second.
    pub swap_in: f64,
    pub swap_out: f64,
    pub faults: f64,
    pub disk_faults: f64,
    pub killed: u64,
    pub waiting: f64,
}

struct Before {
    at: Instant,
    cores: Vec<CpuTimes>,
    stat: String,
    vmstat: String,
    disks: HashMap<String, DiskCounters>,
}

/// Remembers the last look, because the kernel only counts up.
#[derive(Default)]
pub struct Details {
    before: Option<Before>,
    secs: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskSpeed {
    pub read: f64,
    pub write: f64,
    pub reads: f64,
    pub writes: f64,
    /// Average time of one request.
    pub latency_ms: f64,
    pub busy: f64,
}

pub fn disk_speed(a: &DiskCounters, b: &DiskCounters, secs: f64) -> DiskSpeed {
    let per = |a: u64, b: u64| b.saturating_sub(a) as f64 / secs.max(0.05);
    let requests = b.reads.saturating_sub(a.reads) + b.writes.saturating_sub(a.writes);
    DiskSpeed {
        read: per(a.read_bytes, b.read_bytes),
        write: per(a.written_bytes, b.written_bytes),
        reads: per(a.reads, b.reads),
        writes: per(a.writes, b.writes),
        latency_ms: if requests > 0 { b.request_ms.saturating_sub(a.request_ms) as f64 / requests as f64 } else { 0.0 },
        busy: (per(a.busy_ms, b.busy_ms) / 10.0).min(100.0),
    }
}

impl Details {
    pub fn read(&mut self) -> (Cpu, Memory, HashMap<String, DiskSpeed>) {
        let (stat, vmstat, info) = (text("/proc/stat"), text("/proc/vmstat"), text("/proc/meminfo"));
        let now = Before {
            at: Instant::now(),
            cores: stat.lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).filter_map(vitals::cpu_times).collect(),
            stat,
            vmstat,
            disks: vitals::disks(),
        };
        let load = text("/proc/loadavg");
        let mut load = load.split(' ').filter_map(|v| v.parse().ok());
        let every = |file: &str| -> Vec<f64> {
            (0..now.cores.len()).filter_map(|i| number(format!("/sys/devices/system/cpu/cpu{i}/{file}"))).collect()
        };
        let speeds = every("cpufreq/scaling_cur_freq");
        let mut cpu = Cpu {
            cores: vec![0.0; now.cores.len()],
            load: std::array::from_fn(|_| load.next().unwrap_or(0.0)),
            mhz: speeds.iter().sum::<f64>() / speeds.len().max(1) as f64 / 1000.0,
            mhz_max: number("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq").unwrap_or(0.0) / 1000.0,
            temperature: cpu_temperature(),
            throttled: every("thermal_throttle/core_throttle_count").iter().sum::<f64>() as u64,
            waiting: pressure("cpu"),
            ..Cpu::default()
        };
        let m = |k| meminfo(&info, k);
        let mut memory = Memory {
            total: m("MemTotal"),
            available: m("MemAvailable"),
            free: m("MemFree"),
            cached: m("Cached") + m("SReclaimable"),
            buffers: m("Buffers"),
            shared: m("Shmem"),
            swap_total: m("SwapTotal"),
            swap_free: m("SwapFree"),
            killed: counter(&now.vmstat, "oom_kill"),
            waiting: pressure("memory"),
            ..Memory::default()
        };
        let mut speed = HashMap::new();
        if let Some(b) = &self.before {
            self.secs = now.at.duration_since(b.at).as_secs_f64().max(0.05);
            let shares: Vec<_> = b.cores.iter().zip(&now.cores).map(|(a, b)| vitals::cpu_shares(a, b)).collect();
            cpu.cores = shares.iter().map(|s| (s[0] + s[1] + s[4]).min(100.0)).collect();
            cpu.stolen = shares.iter().map(|s| s[4]).sum::<f32>() / shares.len().max(1) as f32;
            let per = |a: &str, b: &str, k: &str| counter(b, k).saturating_sub(counter(a, k)) as f64 / self.secs;
            cpu.switches = per(&b.stat, &now.stat, "ctxt");
            cpu.interrupts = per(&b.stat, &now.stat, "intr");
            const PAGE: f64 = 4096.0;
            memory.swap_in = per(&b.vmstat, &now.vmstat, "pswpin") * PAGE;
            memory.swap_out = per(&b.vmstat, &now.vmstat, "pswpout") * PAGE;
            memory.faults = per(&b.vmstat, &now.vmstat, "pgfault");
            memory.disk_faults = per(&b.vmstat, &now.vmstat, "pgmajfault");
            speed = now.disks.iter().filter_map(|(n, d)| Some((n.clone(), disk_speed(b.disks.get(n)?, d, self.secs)))).collect();
        }
        self.before = Some(now);
        (cpu, memory, speed)
    }
}

// ---- disks ----

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub device: String,
    pub model: String,
    pub serial: String,
    pub size: u64,
    /// `None`: the disk does not tell.
    pub healthy: Option<bool>,
    pub temperature: Option<f64>,
    pub hours: Option<u64>,
    pub spins: bool,
}

/// The disk service of Ubuntu knows model and health without a password.
pub fn drives() -> Vec<Drive> {
    let args = ["--json=short", "--timeout=5", "call", "org.freedesktop.UDisks2", "/org/freedesktop/UDisks2",
        "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"];
    let answer = run("busctl", &args).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut v = parse_drives(&answer);
    if v.is_empty() {
        v = vitals::disks().into_keys().map(|device| Drive {
            size: number(format!("/sys/block/{device}/size")).unwrap_or(0.0) as u64 * 512,
            model: text(format!("/sys/block/{device}/device/model")),
            device,
            ..Drive::default()
        }).collect();
    }
    v.sort_by(|a, b| a.device.cmp(&b.device));
    v
}

fn parse_drives(answer: &serde_json::Value) -> Vec<Drive> {
    let Some(objects) = answer.pointer("/data/0").and_then(|o| o.as_object()) else { return vec![] };
    let get = |o: &serde_json::Value, interface: &str, key: &str| {
        o.get(format!("org.freedesktop.UDisks2.{interface}")).and_then(|i| i.get(key)).and_then(|v| v.get("data")).cloned()
    };
    objects
        .iter()
        .filter_map(|(_, o)| {
            // A whole disk is a block device without a partition entry that belongs to a drive.
            let drive = objects.get(get(o, "Block", "Drive")?.as_str()?)?;
            if o.get("org.freedesktop.UDisks2.Partition").is_some() || get(drive, "Drive", "Optical")?.as_bool()? {
                return None;
            }
            let bytes: Vec<u8> = get(o, "Block", "Device")?.as_array()?.iter().filter_map(|b| b.as_u64().map(|b| b as u8)).take_while(|b| *b != 0).collect();
            let size = get(o, "Block", "Size")?.as_u64()?;
            let string = |k: &str| get(drive, "Drive", k).and_then(|v| v.as_str().map(|s| s.trim().to_string())).unwrap_or_default();
            let nvme = get(drive, "NVMe.Controller", "SmartCriticalWarning").and_then(|v| v.as_array().map(|a| a.is_empty()));
            let updated = |i: &str| get(drive, i, "SmartUpdated").and_then(|v| v.as_u64()).is_some_and(|t| t > 0);
            let ata = updated("Drive.Ata").then(|| get(drive, "Drive.Ata", "SmartFailing")?.as_bool().map(|f| !f)).flatten();
            let kelvin = get(drive, "NVMe.Controller", "SmartTemperature").filter(|_| updated("NVMe.Controller"))
                .or_else(|| get(drive, "Drive.Ata", "SmartTemperature").filter(|_| updated("Drive.Ata")))
                .and_then(|v| v.as_f64()).filter(|k| *k > 0.0);
            Some(Drive {
                device: String::from_utf8_lossy(&bytes).trim_start_matches("/dev/").into(),
                model: format!("{} {}", string("Vendor"), string("Model")).trim().into(),
                serial: string("Serial"),
                size,
                healthy: nvme.filter(|_| updated("NVMe.Controller")).or(ata),
                temperature: kelvin.map(|k| k - 273.15),
                hours: get(drive, "NVMe.Controller", "SmartPowerOnHours").and_then(|v| v.as_u64())
                    .or_else(|| get(drive, "Drive.Ata", "SmartPowerOnSeconds").and_then(|v| v.as_u64()).map(|s| s / 3600)).filter(|h| *h > 0),
                spins: get(drive, "Drive", "RotationRate").and_then(|v| v.as_i64()).is_some_and(|r| r != 0),
            })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub path: String,
    pub source: String,
    pub kind: String,
    pub used: f64,
    pub size: f64,
    pub percent: f64,
    pub inodes: f64,
    /// Only a problem when it was not mounted like this on purpose.
    pub read_only: bool,
}

pub fn volumes() -> Vec<Volume> {
    let mut seen = HashSet::new();
    text("/proc/self/mounts")
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            let (source, path, kind, options) = (*f.first()?, *f.get(1)?, *f.get(2)?, *f.get(3)?);
            if !source.starts_with("/dev/") && kind != "zfs" || kind == "squashfs" || !seen.insert(source.to_string()) {
                return None;
            }
            let path = path.replace("\\040", " ");
            let c = std::ffi::CString::new(path.as_str()).ok()?;
            // SAFETY: `c` is a valid C string and `s` a valid, writable statvfs.
            let s = unsafe {
                let mut s: libc::statvfs = std::mem::zeroed();
                (libc::statvfs(c.as_ptr(), &mut s) == 0).then_some(s)?
            };
            let unit = s.f_frsize as f64;
            let used = s.f_blocks.saturating_sub(s.f_bfree) as f64 * unit;
            let size = used + s.f_bavail as f64 * unit;
            let share = |a: f64, b: f64| if b > 0.0 { a / b * 100.0 } else { 0.0 };
            Some(Volume {
                source: source.trim_start_matches("/dev/").into(),
                kind: kind.into(),
                used,
                size,
                percent: share(used, size),
                inodes: share(s.f_files.saturating_sub(s.f_ffree) as f64, s.f_files as f64),
                read_only: options.split(',').next() == Some("ro"),
                path,
            })
        })
        .collect()
}

/// A part of a disk with files on it that is not mounted: device, name, kind, size.
pub fn not_mounted() -> Vec<(String, String, String, f64)> {
    run("lsblk", &["-J", "-l", "-b", "-o", "PATH,LABEL,SIZE,FSTYPE,MOUNTPOINTS,TYPE,PARTTYPENAME,MODEL"]).map(|t| parse_not_mounted(&t)).unwrap_or_default()
}

fn parse_not_mounted(text: &str) -> Vec<(String, String, String, f64)> {
    const FILES: [&str; 12] = ["ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "vfat", "exfat", "ntfs", "hfsplus", "iso9660", "udf"];
    let all: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    all["blockdevices"].as_array().into_iter().flatten().filter_map(|d| {
        let s = |k: &str| d[k].as_str().unwrap_or("").trim();
        let mounted = d["mountpoints"].as_array().is_some_and(|m| m.iter().any(|p| p.is_string()));
        // The start files of a system are nothing to look into.
        let hidden = s("type") == "loop" || s("parttypename").contains("EFI") || s("parttypename").contains("recovery");
        let name = if s("label").is_empty() { s("path").trim_start_matches("/dev/") } else { s("label") };
        (!mounted && !hidden && FILES.contains(&s("fstype"))).then(|| (s("path").into(), name.into(), s("fstype").into(), d["size"].as_f64().unwrap_or(0.0)))
    }).collect()
}

/// Only what somebody has plugged in or mounted by hand. The computer needs the other ones.
pub fn can_unmount(path: &str) -> bool {
    ["/media/", "/mnt/", "/run/media/"].iter().any(|p| path.starts_with(p)) || path == "/mnt"
}

/// RAID, LVM and ZFS, only what exists here: name, state, healthy.
pub fn arrays() -> Vec<(String, String, bool)> {
    let mut v = parse_raid(&text("/proc/mdstat"));
    for d in read_dir("/sys/block").into_iter().flatten().flatten().map(|e| e.path().join("dm")) {
        if text(d.join("uuid")).starts_with("LVM-") {
            let stopped = text(d.join("suspended")) == "1";
            v.push((format!("LVM {}", text(d.join("name")).replace("--", "-")), if stopped { "suspended" } else { "active" }.into(), !stopped));
        }
    }
    for d in read_dir("/proc/spl/kstat/zfs").into_iter().flatten().flatten() {
        let state = text(d.path().join("state"));
        if !state.is_empty() {
            v.push((format!("ZFS {}", d.file_name().to_string_lossy()), state.to_lowercase(), state == "ONLINE"));
        }
    }
    v
}

fn parse_raid(mdstat: &str) -> Vec<(String, String, bool)> {
    let mut v: Vec<(String, String, bool)> = vec![];
    for l in mdstat.lines() {
        if let Some((name, rest)) = l.split_once(" : ").filter(|(n, _)| n.starts_with("md")) {
            let level = rest.split(' ').find(|w| w.starts_with("raid") || *w == "linear").unwrap_or("raid");
            v.push((format!("RAID {name}"), format!("{level} {}", rest.split(' ').next().unwrap_or("")), !rest.contains("(F)")));
        } else if let (Some(last), Some(s)) = (v.last_mut(), l.rsplit('[').next().filter(|s| s.ends_with(']') && s.starts_with(['U', '_']))) {
            // [UU_]: a missing disk is an underscore.
            last.2 &= !s.contains('_');
        }
    }
    v
}

/// Removed files that a program of the user still holds: their space only comes back when it ends.
pub fn deleted_but_open() -> Vec<(i32, String, u64)> {
    let mut seen = HashSet::new();
    let mut v = vec![];
    for p in read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse().ok()) else { continue };
        for f in read_dir(p.path().join("fd")).into_iter().flatten().flatten().map(|e| e.path()) {
            let Ok(target) = std::fs::read_link(&f) else { continue };
            let Some(name) = target.to_str().and_then(|t| t.strip_suffix(" (deleted)")) else { continue };
            use std::os::unix::fs::MetadataExt;
            let Ok(m) = std::fs::metadata(&f) else { continue };
            let in_memory = ["/dev/shm", "/memfd:", "/dev/", "/proc"].iter().any(|s| name.starts_with(s));
            if m.is_file() && !in_memory && m.blocks() * 512 >= 1 << 20 && seen.insert((m.dev(), m.ino())) {
                v.push((pid, name.to_string(), m.blocks() * 512));
            }
        }
    }
    v.sort_by_key(|f| std::cmp::Reverse(f.2));
    v
}

// ---- network ----

#[derive(Clone, Debug, Default)]
pub struct Interface {
    pub name: String,
    pub up: bool,
    pub hardware: bool,
    pub mac: String,
    pub addresses: Vec<String>,
    pub mbit: Option<f64>,
    pub counters: NetCounters,
}

pub fn interfaces() -> Vec<Interface> {
    let addresses = run("ip", &["-j", "addr"]).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).unwrap_or_default();
    let of = |name: &str| -> Vec<String> {
        let list = addresses.as_array().into_iter().flatten().find(|i| i["ifname"] == name);
        let list = list.and_then(|i| i["addr_info"].as_array()).into_iter().flatten();
        list.filter_map(|a| Some(format!("{}/{}", a["local"].as_str()?, a["prefixlen"]))).collect()
    };
    let mut v: Vec<Interface> = vitals::net()
        .into_iter()
        .filter(|(n, _)| n != "lo")
        .map(|(name, counters)| {
            let d = PathBuf::from("/sys/class/net").join(&name);
            Interface {
                up: text(d.join("carrier")) == "1",
                hardware: crate::network::is_hardware(&name),
                mac: text(d.join("address")),
                addresses: of(&name),
                mbit: number(d.join("speed")).filter(|s| *s > 0.0),
                counters,
                name,
            }
        })
        .collect();
    v.sort_by(|a, b| (!a.hardware, !a.up, &a.name).cmp(&(!b.hardware, !b.up, &b.name)));
    v
}

/// Every route as one line, the way out first.
pub fn routes() -> Vec<(String, String)> {
    let list = run("ip", &["-j", "route"]).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).unwrap_or_default();
    let line = |r: &serde_json::Value| {
        let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
        let way = [s("gateway"), s("dev")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("  ");
        (s("dst"), way)
    };
    list.as_array().into_iter().flatten().map(line).collect()
}

pub fn gateway() -> Option<String> {
    let first = routes().into_iter().find(|(to, _)| to == "default")?.1;
    first.split("  ").next().map(str::to_string)
}

pub fn dns() -> Vec<String> {
    let files = ["/run/systemd/resolve/resolv.conf", "/etc/resolv.conf"];
    let mut v: Vec<String> = files.iter().map(text).find(|t| !t.is_empty()).unwrap_or_default()
        .lines().filter_map(|l| Some(l.strip_prefix("nameserver ")?.trim().to_string())).collect();
    let mut seen = HashSet::new();
    v.retain(|d| seen.insert(d.clone()));
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct Socket {
    pub tcp: bool,
    pub local: String,
    pub remote: String,
    /// `LISTEN`, `ESTABLISHED` …
    pub state: &'static str,
    pub inode: u64,
}

impl Socket {
    /// Waits for connections from other computers.
    pub fn reachable(&self) -> bool {
        self.state == "LISTEN" && !["127.", "[::1]", "::1", "[::ffff:127.", "::ffff:127."].iter().any(|own| self.local.starts_with(own))
    }
}

fn address(hex: &str) -> Option<String> {
    let (ip, port) = hex.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let words: Vec<u32> = (0..ip.len() / 8).filter_map(|i| u32::from_str_radix(ip.get(i * 8..i * 8 + 8)?, 16).ok()).collect();
    // The kernel prints every word in the byte order of the processor.
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
    if let Ok(b) = <[u8; 4]>::try_from(&bytes[..]) {
        return Some(format!("{}:{port}", std::net::Ipv4Addr::from(b)));
    }
    let v6 = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[..]).ok()?);
    Some(match v6.to_ipv4_mapped() {
        Some(v4) => format!("{v4}:{port}"),
        None => format!("[{v6}]:{port}"),
    })
}

fn parse_sockets(text: &str, tcp: bool) -> Vec<Socket> {
    const STATES: [&str; 12] = ["", "ESTABLISHED", "SYN_SENT", "SYN_RECV", "FIN_WAIT1", "FIN_WAIT2", "TIME_WAIT", "CLOSE", "CLOSE_WAIT", "LAST_ACK", "LISTEN", "CLOSING"];
    let one = |l: &str| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let state = usize::from_str_radix(f.get(3)?, 16).ok()?;
        Some(Socket {
            tcp,
            local: address(f.get(1)?)?,
            remote: address(f.get(2)?)?,
            // UDP has no connections; an open port shows as state 7.
            state: if !tcp && state == 7 { "LISTEN" } else { STATES.get(state)? },
            inode: f.get(9)?.parse().ok()?,
        })
    };
    text.lines().skip(1).filter_map(one).collect()
}

pub fn sockets() -> Vec<Socket> {
    ["tcp", "tcp6", "udp", "udp6"].iter().flat_map(|n| parse_sockets(&text(format!("/proc/net/{n}")), n.starts_with("tcp"))).collect()
}

/// Which process of the user holds a socket.
pub fn socket_owners() -> HashMap<u64, i32> {
    let mut m = HashMap::new();
    for p in read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        for f in read_dir(p.path().join("fd")).into_iter().flatten().flatten() {
            let inode = std::fs::read_link(f.path()).ok().and_then(|t| t.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok());
            if let Some(i) = inode {
                m.insert(i, pid);
            }
        }
    }
    m
}

pub fn by_state(list: &[Socket]) -> BTreeMap<&'static str, usize> {
    let mut m = BTreeMap::new();
    for s in list.iter().filter(|s| s.tcp) {
        *m.entry(s.state).or_insert(0) += 1;
    }
    m
}

/// Tracked by the firewall now, and the most it can track.
pub fn tracked() -> Option<(f64, f64)> {
    let f = |n: &str| number(format!("/proc/sys/net/netfilter/nf_conntrack_{n}"));
    Some((f("count")?, f("max")?))
}

/// Lost packets in percent and the average time in milliseconds.
pub fn ping(host: &str) -> Option<(f64, Option<f64>)> {
    // Fails with an exit code when everything is lost, but still prints the numbers.
    let out = std::process::Command::new("ping").args(["-n", "-q", "-c", "4", "-i", "0.3", "-W", "2", "--", host]).env("LC_ALL", "C").output().ok()?;
    parse_ping(&String::from_utf8_lossy(&out.stdout))
}

fn parse_ping(t: &str) -> Option<(f64, Option<f64>)> {
    let lost = t.split("% packet loss").next()?.rsplit(' ').next()?.parse().ok()?;
    let time = t.lines().find(|l| l.starts_with("rtt")).and_then(|l| l.split('=').nth(1)?.split('/').nth(1)?.parse().ok());
    Some((lost, time))
}

/// How long it takes to find the address of a name.
pub fn lookup(name: &str) -> Option<f64> {
    use std::net::ToSocketAddrs;
    let t = Instant::now();
    (name, 443).to_socket_addrs().ok()?.next()?;
    Some(t.elapsed().as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_speed_per_second() {
        let a = DiskCounters::default();
        let b = DiskCounters { reads: 10, read_bytes: 4096, writes: 30, written_bytes: 8192, request_ms: 80, busy_ms: 500 };
        assert_eq!(disk_speed(&a, &b, 2.0), DiskSpeed { read: 2048.0, write: 4096.0, reads: 5.0, writes: 15.0, latency_ms: 2.0, busy: 25.0 });
    }

    #[test]
    fn reads_drives_from_the_disk_service() {
        let v = serde_json::json!({"data": [{
            "/block/nvme0n1": {"org.freedesktop.UDisks2.Block": {"Drive": {"data": "/drives/a"}, "Device": {"data": [47,100,101,118,47,110,0]}, "Size": {"data": 100}}},
            "/block/nvme0n1p1": {"org.freedesktop.UDisks2.Partition": {}, "org.freedesktop.UDisks2.Block": {"Drive": {"data": "/drives/a"}, "Device": {"data": [47,0]}, "Size": {"data": 50}}},
            "/block/loop0": {"org.freedesktop.UDisks2.Block": {"Drive": {"data": "/"}, "Size": {"data": 50}}},
            "/drives/a": {"org.freedesktop.UDisks2.Drive": {"Optical": {"data": false}, "Model": {"data": "Fast"}, "Vendor": {"data": ""}, "RotationRate": {"data": 0}},
                "org.freedesktop.UDisks2.NVMe.Controller": {"SmartUpdated": {"data": 9}, "SmartCriticalWarning": {"data": []}, "SmartTemperature": {"data": 300}, "SmartPowerOnHours": {"data": 12}}},
        }]});
        let d = parse_drives(&v);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].device.as_str(), d[0].model.as_str(), d[0].healthy, d[0].hours, d[0].spins), ("n", "Fast", Some(true), Some(12), false));
        assert!((d[0].temperature.unwrap() - 26.85).abs() < 0.01);
    }

    #[test]
    fn reads_the_name_of_a_card() {
        let t = "00:02.0 \"VGA compatible controller\" \"Intel Corporation\" \"UHD Graphics 630\" -r03 -p00 \"Maker\" \"X\"\n";
        assert_eq!(parse_card(t).as_deref(), Some("Intel Corporation UHD Graphics 630"));
        assert_eq!(parse_card(""), None);
    }

    #[test]
    fn reads_nvidia() {
        let g = parse_nvidia("GeForce RTX 4060, 37, 1024, 8188, 61, 88.5, 2100, 3105\n", Graphics { screens: vec!["DP-1".into()], ..Graphics::default() });
        assert_eq!((g.name.as_str(), g.busy, g.heat, g.watt, g.mhz), ("GeForce RTX 4060", Some(37.0), Some(61.0), Some(88.5), Some((2100.0, 3105.0))));
        assert_eq!((g.memory.unwrap().0, g.screens.len()), (1073741824.0, 1));
        assert_eq!(parse_nvidia("X, [N/A], 1, 2, [N/A], [N/A], 1, 2", Graphics::default()).busy, None);
        assert!(natural("Core 10") > natural("Core 9"));
    }

    #[test]
    fn finds_what_can_be_mounted() {
        let t = r#"{"blockdevices":[{"path":"/dev/sda1","label":"BACKUP","size":100,"fstype":"ext4","mountpoints":[null],"type":"part"},
            {"path":"/dev/sda2","label":null,"size":5,"fstype":"vfat","mountpoints":[null],"type":"part","parttypename":"EFI System"},
            {"path":"/dev/sda3","size":5,"fstype":"swap","mountpoints":[null],"type":"part"},
            {"path":"/dev/sda4","size":5,"fstype":"ext4","mountpoints":["/"],"type":"part"}]}"#;
        assert_eq!(parse_not_mounted(t), [("/dev/sda1".into(), "BACKUP".into(), "ext4".into(), 100.0)]);
        assert!(can_unmount("/media/me/USB") && !can_unmount("/") && !can_unmount("/home") && !can_unmount("/boot/efi"));
    }

    #[test]
    fn finds_broken_raid() {
        let t = "Personalities : [raid1]\nmd0 : active raid1 sdb1[1] sda1[0]\n      100 blocks [2/2] [UU]\n\nmd1 : active raid1 sdb2[1]\n      100 blocks [2/1] [_U]\nunused devices: <none>\n";
        assert_eq!(parse_raid(t), [("RAID md0".into(), "raid1 active".into(), true), ("RAID md1".into(), "raid1 active".into(), false)]);
    }

    #[test]
    fn reads_sockets() {
        let t = "sl local rem st\n 0: 0100007F:1F90 00000000:0000 0A 0:0 0:0 0 1000 0 555 1\n 1: 0100007F:1F90 0200007F:0050 01 0:0 0:0 0 1000 0 556 1\n";
        let v = parse_sockets(t, true);
        assert_eq!((v[0].local.as_str(), v[0].state, v[0].inode), ("127.0.0.1:8080", "LISTEN", 555));
        assert_eq!((v[1].remote.as_str(), v[1].state), ("127.0.0.2:80", "ESTABLISHED"));
        assert_eq!(address("0000000000000000FFFF00000100007F:0050").unwrap(), "127.0.0.1:80");
        assert_eq!(by_state(&v)["LISTEN"], 1);
    }

    #[test]
    fn reads_ping() {
        let t = "4 packets transmitted, 3 received, 25% packet loss, time 900ms\nrtt min/avg/max/mdev = 0.5/1.25/2.0/0.1 ms\n";
        assert_eq!(parse_ping(t), Some((25.0, Some(1.25))));
        assert_eq!(parse_ping("4 packets transmitted, 0 received, 100% packet loss, time 900ms\n"), Some((100.0, None)));
    }

    #[test]
    fn this_computer_answers() {
        let mut d = Details::default();
        d.read();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let (cpu, memory, _) = d.read();
        assert!(!cpu.cores.is_empty() && memory.total > memory.available);
        let c = computer();
        assert!(c.threads >= c.cores && !c.kernel.is_empty());
        assert!(volumes().iter().any(|v| v.path == "/" && v.percent > 0.0));
    }
}
