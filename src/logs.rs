//! Reads the system log (journal). Many accounts may only read it with an administrator password.

use crate::units::run;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Microseconds since 1970.
    pub time: i64,
    /// 0 (worst) to 7
    pub priority: u8,
    pub source: String,
    pub unit: String,
    pub message: String,
    pub kernel: bool,
    /// Logins, `sudo`.
    pub security: bool,
}

/// Choices of the page, in its order.
pub const HOURS: [u32; 4] = [1, 24, 168, 0]; // 0: since the computer started
const MOST: &str = "5000";

fn text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        // Messages with control characters come as a list of bytes.
        serde_json::Value::Array(a) => {
            let b: Vec<u8> = a.iter().filter_map(|x| x.as_u64().map(|x| x as u8)).collect();
            String::from_utf8_lossy(&b).into_owned()
        }
        _ => String::new(),
    }
}

fn parse(out: &str) -> Vec<Entry> {
    let one = |l: &str| {
        let v: serde_json::Value = serde_json::from_str(l).ok()?;
        let get = |k: &str| v.get(k).map(text).unwrap_or_default();
        let unit = [get("_SYSTEMD_USER_UNIT"), get("_SYSTEMD_UNIT")].into_iter().find(|u| !u.is_empty()).unwrap_or_default();
        let source = [get("CONTAINER_NAME"), get("SYSLOG_IDENTIFIER"), get("_COMM")].into_iter().find(|u| !u.is_empty()).unwrap_or_default();
        Some(Entry {
            time: get("__REALTIME_TIMESTAMP").parse().ok()?,
            priority: get("PRIORITY").parse().unwrap_or(6),
            kernel: get("_TRANSPORT") == "kernel",
            security: matches!(get("SYSLOG_FACILITY").as_str(), "4" | "10"),
            source,
            unit: crate::units::unescape(&unit),
            message: get("MESSAGE").chars().filter(|c| *c == '\n' || !c.is_control()).collect::<String>().trim_end().to_string(),
        })
    };
    out.lines().filter_map(one).collect()
}

fn arguments(hours: u32, unit: Option<(&str, bool)>) -> Vec<String> {
    let mut a: Vec<String> = ["--no-pager", "--quiet", "-o", "json", "-r", "-n", MOST].iter().map(|s| s.to_string()).collect();
    match hours {
        0 => a.push("-b".into()),
        h => a.push(format!("--since=-{h}h")),
    }
    if let Some((name, user)) = unit {
        a.push(format!("{}={name}", if user { "--user-unit" } else { "--unit" }));
    }
    a
}

/// Newest first. `Ok(None)`: this account may not read the log.
pub fn read(hours: u32, unit: Option<(&str, bool)>, as_admin: bool) -> Result<Option<Vec<Entry>>, String> {
    let args = arguments(hours, unit);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if as_admin {
        let full: Vec<&str> = ["/usr/bin/journalctl"].into_iter().chain(args).collect();
        return run("pkexec", &full).map(|t| Some(parse(&t)));
    }
    if !may_read() {
        // The own entries may still be readable.
        let own = run("journalctl", &args).map(|t| parse(&t)).unwrap_or_default();
        return Ok((!own.is_empty()).then_some(own));
    }
    run("journalctl", &args).map(|t| Some(parse(&t)))
}

/// Entries since a time in microseconds, that one included.
pub fn newer(than: i64) -> Result<Vec<Entry>, String> {
    let since = format!("--since=@{}", if than > 0 { than / 1_000_000 } else { crate::history::now() - 60 });
    run("journalctl", &["--no-pager", "--quiet", "-o", "json", "-r", "-n", "1000", &since]).map(|t| parse(&t))
}

/// Whether the log of the whole computer can be opened without a password.
pub fn may_read() -> bool {
    let Ok(id) = std::fs::read_to_string("/etc/machine-id") else { return false };
    ["/var/log/journal", "/run/log/journal"]
        .iter()
        .any(|d| std::fs::File::open(format!("{d}/{}/system.journal", id.trim())).is_ok())
}

/// What the page asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// 0 all, 1 warnings and worse, 2 errors only
    pub severity: i32,
    /// 0 all, 1 apps and services, 2 kernel, 3 logins and sudo, 4 Docker
    pub source: i32,
    pub find: String,
}

impl Filter {
    pub fn fits(&self, e: &Entry) -> bool {
        let severe = match self.severity { 1 => e.priority <= 4, 2 => e.priority <= 3, _ => true };
        let from = match self.source {
            1 => !e.kernel && !e.security,
            2 => e.kernel,
            3 => e.security,
            4 => e.unit.starts_with("docker") || e.source == "dockerd" || e.unit.starts_with("containerd"),
            _ => true,
        };
        let find = self.find.to_lowercase();
        severe && from && (find.is_empty() || [&e.message, &e.source, &e.unit].iter().any(|t| t.to_lowercase().contains(&find)))
    }
}

/// The same message with other numbers is the same problem.
fn shape(e: &Entry) -> String {
    let mut out = format!("{}:", e.source);
    let mut digits = false;
    for c in e.message.chars().take(200) {
        let d = c.is_ascii_hexdigit() && (digits || c.is_ascii_digit());
        if !d {
            out.push(c);
        } else if !digits {
            out.push('#');
        }
        digits = d;
    }
    out
}

/// Newest entry of every problem and how often it came, most frequent first.
pub fn repeated<'a>(list: impl Iterator<Item = &'a Entry>) -> Vec<(&'a Entry, usize)> {
    let mut seen: HashMap<String, (&Entry, usize)> = HashMap::new();
    for e in list {
        seen.entry(shape(e)).or_insert((e, 0)).1 += 1;
    }
    let mut v: Vec<_> = seen.into_values().filter(|(_, n)| *n > 1).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.time.cmp(&a.0.time)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = concat!(
        r#"{"__REALTIME_TIMESTAMP":"1800000000000000","PRIORITY":"3","SYSLOG_IDENTIFIER":"kernel","_TRANSPORT":"kernel","MESSAGE":"disk error at 0x12ab"}"#, "\n",
        r#"{"__REALTIME_TIMESTAMP":"1800000001000000","PRIORITY":"3","SYSLOG_IDENTIFIER":"kernel","_TRANSPORT":"kernel","MESSAGE":"disk error at 0x99"}"#, "\n",
        r#"{"__REALTIME_TIMESTAMP":"1800000002000000","PRIORITY":"6","SYSLOG_IDENTIFIER":"sudo","SYSLOG_FACILITY":"10","MESSAGE":[104,105,27]}"#, "\n",
        "broken\n",
    );

    #[test]
    fn reads_and_filters() {
        let v = parse(TEXT);
        assert_eq!(v.len(), 3);
        assert_eq!(v[2].message, "hi", "bytes become text without control characters");
        let count = |f: Filter| v.iter().filter(|e| f.fits(e)).count();
        assert_eq!(count(Filter::default()), 3);
        assert_eq!(count(Filter { severity: 2, ..Default::default() }), 2);
        assert_eq!(count(Filter { source: 3, ..Default::default() }), 1);
        assert_eq!(count(Filter { find: "DISK".into(), source: 2, ..Default::default() }), 2);
    }

    #[test]
    fn counts_repeated_problems() {
        let v = parse(TEXT);
        let r = repeated(v.iter());
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].1, r[0].0.message.as_str()), (2, "disk error at 0x12ab"));
    }

    #[test]
    fn asks_for_one_service() {
        let a = arguments(24, Some(("docker.service", false)));
        assert!(a.contains(&"--since=-24h".into()) && a.contains(&"--unit=docker.service".into()));
        assert!(arguments(0, None).contains(&"-b".into()));
    }
}
