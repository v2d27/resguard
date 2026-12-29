//! The values behind the charts: a fixed set, measured at every step whatever the taskbar shows.

use crate::network::Known;
use std::collections::HashMap;
use std::fs::read_to_string;
use std::time::Instant;

pub const CPU: usize = 0;
pub const USER: usize = 1;
pub const SYSTEM: usize = 2;
pub const WAIT: usize = 3;
pub const MEMORY: usize = 4;
pub const CACHED: usize = 5;
pub const SWAP: usize = 6;
pub const DISK: usize = 7;
pub const READ: usize = 8;
pub const WRITE: usize = 9;
pub const RECEIVE: usize = 10;
pub const SEND: usize = 11;
pub const COUNT: usize = 12;
/// Names in the history files. Percent, or bytes per second for the last four.
pub const NAMES: [&str; COUNT] = [
    "processor", "processor_user", "processor_system", "processor_waiting", "memory", "memory_cached", "swap", "disk",
    "disk_read", "disk_write", "network_receive", "network_send",
];

pub type Values = [f32; COUNT];

/// Counters of one disk since the start of the computer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskCounters {
    pub reads: u64,
    pub read_bytes: u64,
    pub writes: u64,
    pub written_bytes: u64,
    /// Time that all requests took together.
    pub request_ms: u64,
    pub busy_ms: u64,
}

/// Counters of one network interface.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetCounters {
    pub received: u64,
    pub received_packets: u64,
    pub receive_errors: u64,
    pub receive_drops: u64,
    pub sent: u64,
    pub sent_packets: u64,
    pub send_errors: u64,
    pub send_drops: u64,
}

/// user, system, waiting, idle, stolen, total
pub type CpuTimes = [u64; 6];

pub fn cpu_times(line: &str) -> Option<CpuTimes> {
    let v: Vec<u64> = line.split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
    let [user, nice, system, idle, wait, irq, softirq, steal] = v[..] else { return None };
    Some([user + nice, system + irq + softirq, wait, idle, steal, v.iter().sum()])
}

/// Share of every part in percent, between two looks.
pub fn cpu_shares(a: &CpuTimes, b: &CpuTimes) -> [f32; 5] {
    let total = b[5].saturating_sub(a[5]).max(1) as f32;
    std::array::from_fn(|i| b[i].saturating_sub(a[i]) as f32 / total * 100.0)
}

/// Whole disks only: no partitions, no snap images, nothing that is built on other disks.
pub fn is_disk(name: &str) -> bool {
    !["loop", "ram", "zram", "dm-", "md", "sr", "fd"].iter().any(|p| name.starts_with(p))
        && std::path::Path::new("/sys/block").join(name).exists()
}

pub fn parse_disks(text: &str, mut wanted: impl FnMut(&str) -> bool) -> HashMap<String, DiskCounters> {
    let parse = |l: &str| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let n = |i: usize| f.get(i)?.parse::<u64>().ok();
        let name = *f.get(2)?;
        // The kernel always counts in blocks of 512 bytes.
        wanted(name).then_some(())?;
        Some((name.to_string(), DiskCounters {
            reads: n(3)?,
            read_bytes: n(5)? * 512,
            writes: n(7)?,
            written_bytes: n(9)? * 512,
            request_ms: n(6)? + n(10)?,
            busy_ms: n(12)?,
        }))
    };
    text.lines().filter_map(parse).collect()
}

pub fn disks() -> HashMap<String, DiskCounters> {
    parse_disks(&read_to_string("/proc/diskstats").unwrap_or_default(), is_disk)
}

pub fn parse_net(text: &str) -> HashMap<String, NetCounters> {
    let parse = |l: &str| {
        let (name, rest) = l.split_once(':')?;
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        let g = |i: usize| v.get(i).copied();
        Some((name.trim().to_string(), NetCounters {
            received: g(0)?, received_packets: g(1)?, receive_errors: g(2)?, receive_drops: g(3)?,
            sent: g(8)?, sent_packets: g(9)?, send_errors: g(10)?, send_drops: g(11)?,
        }))
    };
    text.lines().filter_map(parse).collect()
}

pub fn net() -> HashMap<String, NetCounters> {
    parse_net(&read_to_string("/proc/net/dev").unwrap_or_default())
}

pub fn meminfo(info: &str, key: &str) -> u64 {
    info.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024
}

struct Last {
    at: Instant,
    cpu: CpuTimes,
    moved: [u64; 2],
}

#[derive(Default)]
pub struct Vitals {
    last: Option<Last>,
    disks: Known,
}

impl Vitals {
    /// `disk` is the use of the main disk in percent, which the caller knows already.
    /// `net` is received and sent, in bytes per second. `stat` and `info` are `/proc/stat` and `/proc/meminfo`.
    pub fn read(&mut self, stat: &str, info: &str, disk: f32, net: [f64; 2]) -> Values {
        let cpu = stat.lines().next().and_then(cpu_times).unwrap_or_default();
        let mut moved = [0; 2];
        let text = read_to_string("/proc/diskstats").unwrap_or_default();
        for d in parse_disks(&text, |n| self.disks.check(n, is_disk)).values() {
            moved[0] += d.read_bytes;
            moved[1] += d.written_bytes;
        }
        let now = Instant::now();
        let mut v = [0.0; COUNT];
        if let Some(l) = &self.last {
            let s = cpu_shares(&l.cpu, &cpu);
            (v[USER], v[SYSTEM], v[WAIT]) = (s[0], s[1], s[2]);
            v[CPU] = (s[0] + s[1] + s[4]).min(100.0);
            let secs = now.duration_since(l.at).as_secs_f32().max(0.05);
            for i in 0..2 {
                v[READ + i] = moved[i].saturating_sub(l.moved[i]) as f32 / secs;
            }
        }
        (v[RECEIVE], v[SEND]) = (net[0] as f32, net[1] as f32);
        let m = |k| meminfo(info, k) as f32;
        let share = |part: f32, whole: f32| if whole > 0.0 { (part / whole * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        let total = m("MemTotal");
        v[MEMORY] = share(total - m("MemAvailable"), total);
        v[CACHED] = share(m("Cached") + m("Buffers") + m("SReclaimable"), total);
        v[SWAP] = share(m("SwapTotal") - m("SwapFree"), m("SwapTotal"));
        v[DISK] = disk;
        self.last = Some(Last { at: now, cpu, moved });
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_processor_time() {
        let a = cpu_times("cpu  100 0 100 700 100 0 0 0 0 0").unwrap();
        let b = cpu_times("cpu  130 10 120 730 105 0 0 5 0 0").unwrap();
        assert_eq!(cpu_shares(&a, &b).map(f32::round), [40.0, 20.0, 5.0, 30.0, 5.0]);
        assert_eq!(cpu_shares(&a, &a), [0.0; 5]);
        assert!(cpu_times("cpu 1 2").is_none());
    }

    #[test]
    fn reads_counters() {
        let d = parse_disks(" 259 0 nvme0n1 10 0 8 100 20 0 16 300 0 50 400 0\n 259 1 nvme0n1p1 1 0 1 1 1 0 1 1 0 1 1\n", |n| n == "nvme0n1");
        assert_eq!(d.len(), 1);
        assert_eq!(d["nvme0n1"], DiskCounters { reads: 10, read_bytes: 4096, writes: 20, written_bytes: 8192, request_ms: 400, busy_ms: 50 });
        let n = parse_net("Inter-| x\n face |bytes\n  eno1: 100 2 3 4 0 0 0 0 200 5 6 7 0 0 0 0\n");
        assert_eq!((n["eno1"].received, n["eno1"].receive_drops, n["eno1"].sent, n["eno1"].send_drops), (100, 4, 200, 7));
    }

    #[test]
    fn this_computer_has_sensible_values() {
        let mut v = Vitals::default();
        let text = |n: &str| read_to_string(format!("/proc/{n}")).unwrap();
        v.read(&text("stat"), &text("meminfo"), 5.0, [0.0, 0.0]);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let r = v.read(&text("stat"), &text("meminfo"), 5.0, [0.0, 0.0]);
        assert!(r[..=DISK].iter().all(|x| (0.0..=100.0).contains(x)), "{r:?}");
        assert!(r[MEMORY] > 0.0 && r[DISK] == 5.0);
    }
}
