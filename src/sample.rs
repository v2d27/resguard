//! Reads the current usage from the kernel.

use crate::config::{Config, Format, Kind, Metric};
use crate::i18n::{tr, trf};
use crate::icons::{self, Glyph};
use crate::network::{MBIT, Network};
use std::fs::read_to_string;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub percent: f64,
    pub used: f64,
    pub max: f64,
    /// The highest possible value is not known, only assumed. No reason for a warning.
    pub guess: bool,
}

impl Reading {
    fn of(used: f64, max: f64) -> Self {
        let percent = if max > 0.0 { (used / max * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        Self { percent, used, max, guess: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Critical,
}

pub fn level(percent: f64, m: &Metric) -> Level {
    if percent >= m.critical {
        Level::Critical
    } else if percent >= m.warn {
        Level::Warn
    } else {
        Level::Ok
    }
}

pub fn level_of(r: &Reading, m: &Metric) -> Level {
    if r.guess { Level::Ok } else { level(r.percent, m) }
}

/// Mbit/s that stand for 100% in the charts while the speed of the line is not known.
const ASSUMED: f64 = 100.0;

/// `chosen` in Mbit/s, 0 for the speed of the network card.
fn traffic(now: f64, chosen: u32, line: Option<f64>) -> Reading {
    let max = if chosen > 0 { Some(chosen as f64 * MBIT) } else { line };
    Reading { guess: max.is_none(), ..Reading::of(now, max.unwrap_or(ASSUMED * MBIT)) }
}

pub struct Sampler {
    last_cpu: Option<(u64, u64)>,
    pub cores: f64,
    pub mem_total: u64,
    pub swap_total: u64,
    /// Texts of the last measurement, for everything else that needs them.
    pub stat: String,
    pub info: String,
    pub network: Network,
}

impl Sampler {
    pub fn new() -> Self {
        let info = read_to_string("/proc/meminfo").unwrap_or_default();
        let stat = read_to_string("/proc/stat").unwrap_or_default();
        let mut network = Network::default();
        network.read();
        Self {
            network,
            last_cpu: cpu_times(&stat),
            cores: core_count(&stat) as f64,
            mem_total: mem_field(&info, "MemTotal"),
            swap_total: mem_field(&info, "SwapTotal"),
            stat,
            info,
        }
    }

    pub fn read(&mut self, metrics: &[Metric]) -> Vec<Reading> {
        let info = read_to_string("/proc/meminfo").unwrap_or_default();
        self.swap_total = mem_field(&info, "SwapTotal");
        let stat = read_to_string("/proc/stat").unwrap_or_default();
        let now = cpu_times(&stat);
        let cpu = match (self.last_cpu, now) {
            (Some(a), Some(b)) => cpu_share(a, b),
            _ => 0.0,
        };
        self.last_cpu = now;
        self.network.read();
        let net = &mut self.network;
        let readings = metrics
            .iter()
            .map(|m| match m.kind {
                Kind::Cpu => Reading::of(cpu * self.cores, self.cores),
                Kind::Memory => {
                    let total = mem_field(&info, "MemTotal");
                    Reading::of(total.saturating_sub(mem_field(&info, "MemAvailable")) as f64, total as f64)
                }
                Kind::Swap => Reading::of(
                    self.swap_total.saturating_sub(mem_field(&info, "SwapFree")) as f64,
                    self.swap_total as f64,
                ),
                Kind::Disk => disk(&m.path),
                Kind::Download | Kind::Upload => {
                    let now = if m.kind == Kind::Download { net.received } else { net.sent };
                    let line = if m.speed == 0 { net.line() } else { None };
                    traffic(now, m.speed, line)
                }
                Kind::Io => {
                    let text = read_to_string("/proc/pressure/io").unwrap_or_default();
                    Reading::of(pressure_avg10(&text), 100.0)
                }
            })
            .collect();
        (self.stat, self.info) = (stat, info);
        readings
    }
}

fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let v: Vec<u64> = stat
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|x| x.parse().ok())
        .collect();
    let total: u64 = v.iter().sum();
    (v.len() >= 5).then(|| (total - v[3] - v[4], total))
}

fn cpu_share(a: (u64, u64), b: (u64, u64)) -> f64 {
    let total = b.1.saturating_sub(a.1);
    if total == 0 { 0.0 } else { (b.0.saturating_sub(a.0)) as f64 / total as f64 }
}

fn core_count(stat: &str) -> usize {
    let n = stat
        .lines()
        .filter(|l| l.starts_with("cpu") && !l.starts_with("cpu "))
        .count();
    n.max(1)
}

/// Value in bytes.
fn mem_field(info: &str, key: &str) -> u64 {
    info.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024
}

fn pressure_avg10(text: &str) -> f64 {
    text.lines()
        .find(|l| l.starts_with("some"))
        .and_then(|l| l.split_whitespace().find_map(|f| f.strip_prefix("avg10=")))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// Same calculation as `df`: the space reserved for root does not count as usable.
pub fn disk(path: &str) -> Reading {
    let Ok(c) = std::ffi::CString::new(path) else { return Reading::default() };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid C string and `s` a valid, writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Reading::default();
    }
    let unit = s.f_frsize as f64;
    let used = s.f_blocks.saturating_sub(s.f_bfree) as f64 * unit;
    Reading::of(used, used + s.f_bavail as f64 * unit)
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn number(v: f64) -> String {
    if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") }
}

/// Size for people: `512 MB`, `8.1 GB`.
pub fn size(bytes: f64) -> String {
    if bytes < GIB {
        format!("{:.0} MB", bytes / 1024.0 / 1024.0)
    } else {
        format!("{} GB", number(bytes / GIB))
    }
}

/// Like `size`, also for less than a megabyte.
pub fn small_size(bytes: f64) -> String {
    const KB: f64 = 1024.0;
    match bytes {
        b if b < 1000.0 * KB => format!("{:.0} KB", b / KB),
        b if b < 10.0 * KB * KB => format!("{:.1} MB", b / KB / KB),
        b => size(b),
    }
}

pub fn percent_text(r: &Reading) -> String {
    format!("{:.0}%", r.percent)
}

/// Number and unit: `85` and `K`, `1.2` and `M`.
fn speed(bytes: f64) -> (String, char) {
    match bytes / 1024.0 {
        k if k < 999.5 => (format!("{k:.0}"), 'K'),
        k if k < 9.95 * 1024.0 => (format!("{:.1}", k / 1024.0), 'M'),
        k if k < 999.5 * 1024.0 => (format!("{:.0}", k / 1024.0), 'M'),
        k => (format!("{:.1}", k / 1024.0 / 1024.0), 'G'),
    }
}

/// The most important number: a share, or for the network the speed.
pub fn main_text(kind: Kind, r: &Reading) -> String {
    if !kind.is_network() {
        return percent_text(r);
    }
    let (number, unit) = speed(r.used);
    format!("{number} {unit}B/s")
}

/// Long form for the window and the menu.
pub fn value_text(kind: Kind, r: &Reading) -> String {
    match kind {
        Kind::Cpu => trf("{} of {} cores", &[&format!("{:.1}", r.used), &format!("{:.0}", r.max)]),
        Kind::Io => trf("{} of the time", &[&percent_text(r)]),
        Kind::Download | Kind::Upload if r.guess => tr("Speed of the line unknown"),
        Kind::Download | Kind::Upload => trf("{} of {} Mbit/s", &[&percent_text(r), &format!("{:.0}", r.max / MBIT)]),
        _ if r.max <= 0.0 => tr("Not available"),
        _ => trf("{} of {} GB", &[&number(r.used / GIB), &number(r.max / GIB)]),
    }
}

const PAD: &str = "\u{2007}"; // blank as wide as a digit
const THIN: char = '\u{2009}';

/// Around a value over its level, for the GNOME extension, which draws it in colour: start, text for a taskbar without
/// colours, `PLAIN_END`, value, `END`. They are invisible and have no width.
const WARN: char = '\u{2061}';
const CRITICAL: char = '\u{2063}';
const PLAIN_END: char = '\u{2062}';
const END: char = '\u{2064}';

/// For everybody who reads the text elsewhere.
pub fn without_signs(label: &str) -> String {
    label.replace([WARN, CRITICAL, PLAIN_END, END], "")
}

/// Short form for the taskbar. Padded so that usual changes do not move the text.
fn panel_value(kind: Kind, r: &Reading, format: Format) -> String {
    match (format, kind) {
        (_, Kind::Download | Kind::Upload) => {
            let (number, unit) = speed(r.used);
            format!("{}{number}{unit}", PAD.repeat(2usize.saturating_sub(number.len())))
        }
        (Format::Value, Kind::Cpu) => format!("{:.1}/{:.0}", r.used, r.max),
        (Format::Value, Kind::Memory | Kind::Swap | Kind::Disk) => {
            format!("{}/{}G", number(r.used / GIB), number(r.max / GIB))
        }
        _ => {
            let p = percent_text(r);
            if p.len() < 3 { format!("{PAD}{p}") } else { p }
        }
    }
}

/// With `icons`, the first symbol is left out: it is the picture of the taskbar item.
pub fn panel_label(c: &Config, readings: &[Reading], icons: bool) -> String {
    let parts: Vec<String> = c
        .metrics
        .0
        .iter()
        .zip(readings)
        .filter(|(m, _)| m.in_panel)
        .enumerate()
        .map(|(i, (m, r))| {
            let value = panel_value(m.kind, r, c.panel.format);
            let text = match icons {
                true if i == 0 && Glyph::of(m).is_some() => value,
                // Arrows are narrow enough to stand right before the number.
                true if m.kind.is_network() && m.icon.is_empty() => format!("{}{value}", icons::text(m)),
                true => format!("{}{THIN}{value}", icons::text(m)),
                false => format!("{} {value}", tr(&m.label)),
            };
            let (start, plain) = match level_of(r, m) {
                Level::Ok => return text,
                Level::Warn => (WARN, &c.panel.warn_marker),
                Level::Critical => (CRITICAL, &c.panel.critical_marker),
            };
            format!("{start}{plain}{PLAIN_END}{text}{END}")
        })
        .collect();
    parts.join(&c.panel.separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_uses_the_difference_between_two_reads() {
        let a = cpu_times("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 1 1 1 1\n").unwrap();
        let b = cpu_times("cpu  150 0 150 750 150 0 0 0 0 0\n").unwrap();
        assert_eq!(a, (200, 1000));
        assert!((cpu_share(a, b) - 0.5).abs() < 1e-9);
        assert_eq!(cpu_share(a, a), 0.0);
    }

    #[test]
    fn parses_kernel_files() {
        assert_eq!(mem_field("MemTotal:  16 kB\nMemAvailable: 4 kB\n", "MemAvailable"), 4096);
        assert_eq!(pressure_avg10("some avg10=12.50 avg60=1.00 total=1\nfull avg10=3.00\n"), 12.5);
        assert_eq!(core_count("cpu  1\ncpu0 1\ncpu1 1\nintr 5\n"), 2);
    }

    #[test]
    fn panel_text_switches_format_and_marks_high_usage() {
        let mut c = Config::default();
        let r = vec![
            Reading::of(1.0, 12.0),
            Reading::of(14.5 * GIB, 15.4 * GIB),
            Reading::of(146.0 * GIB, 177.0 * GIB),
            Reading::default(),
            Reading::default(),
        ];
        assert_eq!(panel_label(&c, &r, false), "CPU \u{2007}8%   \u{2063}!!\u{2062}RAM 94%\u{2064}   DISK 82%");
        assert_eq!(without_signs(&panel_label(&c, &r, false)), "CPU \u{2007}8%   !!RAM 94%   DISK 82%");
        assert_eq!(panel_label(&c, &r, true), "\u{2007}8%   \u{2063}!!\u{2062}\u{10F5A1}\u{2009}94%\u{2064}   \u{10F5A2}\u{2009}82%");
        c.metrics.0[0].icon = "⚙".into();
        assert!(panel_label(&c, &r, true).starts_with("⚙\u{2009}\u{2007}8%"), "an own symbol is part of the text");
        c.panel.format = Format::Value;
        assert_eq!(panel_label(&c, &r, false), "CPU 1.0/12   \u{2063}!!\u{2062}RAM 14.5/15.4G\u{2064}   DISK 146/177G");
    }

    #[test]
    fn traffic_is_a_share_of_the_line() {
        let r = traffic(6.25e6, 0, Some(100.0 * MBIT));
        assert!(!r.guess && r.percent == 50.0);
        assert_eq!(value_text(Kind::Download, &r), "50% of 100 Mbit/s");
        assert_eq!(main_text(Kind::Download, &r), "6.0 MB/s");
        assert_eq!(traffic(6.25e6, 50, Some(100.0 * MBIT)).percent, 100.0, "the own value comes first");
        let c = Config::default();
        let m = c.metrics.0.iter().find(|m| m.kind == Kind::Download).unwrap();
        assert_eq!(level_of(&traffic(1e9, 50, None), m), Level::Critical);
        assert_eq!(level_of(&traffic(1e9, 0, None), m), Level::Ok, "no warning about a line nobody knows");
    }

    #[test]
    fn traffic_is_short_in_the_taskbar() {
        let texts = [0.0, 1023.0 * 1024.0, 1.2e6, 9.99e6, 118e6, 1.2e9].map(|b| panel_value(Kind::Upload, &traffic(b, 0, None), Format::Value));
        assert_eq!(texts, ["\u{2007}0K", "1.0M", "1.1M", "9.5M", "113M", "1.1G"]);
        let c = Config::default();
        let mut r = vec![Reading::default(); 7];
        (r[5], r[6]) = (traffic(1.2e6, 0, None), traffic(85.0 * 1024.0, 0, None));
        assert!(panel_label(&c, &r, true).ends_with("   ↓1.1M   ↑85K"));
        assert!(panel_label(&c, &r, false).ends_with("   DOWN 1.1M   UP 85K"));
    }

    #[test]
    fn reads_this_computer() {
        let mut s = Sampler::new();
        let r = s.read(&Config::default().metrics.0);
        assert!(r[1].percent > 0.0 && r[1].max > 0.0);
        assert!(r[2].percent > 0.0 && r[2].max > 0.0);
    }
}
