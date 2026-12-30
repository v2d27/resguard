//! Ubuntu settings that need an administrator. Nothing runs before the user confirms,
//! and pkexec asks for the password.
//!
//! The script is built only from the fixed commands below plus checked names and numbers,
//! so a changed config file cannot smuggle a command into the root shell.

use crate::config::{Setting, SettingKind};
use crate::i18n::{tr, trf};
use crate::units::run;
use std::collections::BTreeMap;
use std::path::PathBuf;

const SYSCTL: &str = "/etc/sysctl.d/90-resguard.conf";
const JOURNAL: &str = "/etc/systemd/journald.conf.d/90-resguard.conf";
const OOMD: &str = "/etc/systemd/system/user@.service.d/90-resguard.conf";

fn valid_key(key: &str) -> bool {
    key.strip_prefix("vm.")
        .is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
}

pub fn id(s: &Setting) -> String {
    match s.kind {
        SettingKind::Sysctl => s.key.clone(),
        SettingKind::Journal => "journal".into(),
        SettingKind::Oomd => "oomd".into(),
    }
}

/// Value in use now, `None` when Ubuntu decides by itself.
pub fn current(s: &Setting) -> Option<i64> {
    match s.kind {
        SettingKind::Sysctl if valid_key(&s.key) => {
            std::fs::read_to_string(format!("/proc/sys/{}", s.key.replace('.', "/"))).ok()?.trim().parse().ok()
        }
        SettingKind::Sysctl => None,
        SettingKind::Journal => {
            let text = run("systemd-analyze", &["cat-config", "systemd/journald.conf"]).ok()?;
            let v = text.lines().rev().find_map(|l| l.trim().strip_prefix("SystemMaxUse="))?;
            megabytes(v.trim())
        }
        SettingKind::Oomd => {
            // SAFETY: getuid has no preconditions.
            let unit = format!("user@{}.service", unsafe { libc::getuid() });
            let v = run("systemctl", &["show", &unit, "-p", "ManagedOOMMemoryPressureLimit", "--value"]).ok()?;
            percent(v.trim())
        }
    }
}

fn megabytes(v: &str) -> Option<i64> {
    let digits = v.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let n: f64 = digits.parse().ok()?;
    let factor = match v[digits.len()..].chars().next() {
        Some('K') => 1.0 / 1024.0,
        Some('M') => 1.0,
        Some('G') => 1024.0,
        Some('T') => 1024.0 * 1024.0,
        _ => 1.0 / 1024.0 / 1024.0,
    };
    Some((n * factor).round() as i64)
}

/// systemd reports the limit as `50%` or as a fraction of 2^32.
fn percent(v: &str) -> Option<i64> {
    if let Some(p) = v.strip_suffix('%') {
        return p.parse::<f64>().ok().map(|f| f.round() as i64);
    }
    let raw: f64 = v.parse().ok()?;
    (raw > 0.0).then(|| (raw / 4294967295.0 * 100.0).round() as i64)
}

/// Shell script that makes `values` permanent. `values` holds id -> new value.
pub fn script(settings: &[Setting], values: &BTreeMap<String, i64>) -> Result<String, String> {
    let mut sysctl = Vec::new();
    let mut journal = None;
    let mut oomd = None;
    for s in settings {
        let Some(&v) = values.get(&id(s)) else { continue };
        if v < s.min || v > s.max {
            return Err(trf("{}: choose a value from {} to {}", &[&tr(&s.name), &s.min.to_string(), &s.max.to_string()]));
        }
        match s.kind {
            SettingKind::Sysctl if valid_key(&s.key) => sysctl.push(format!("{} = {v}", s.key)),
            SettingKind::Sysctl => return Err(trf("{}: only vm.* settings are allowed", &[&tr(&s.name)])),
            SettingKind::Journal => journal = Some(v),
            SettingKind::Oomd => oomd = Some(v),
        }
    }
    let mut out = vec!["set -e".to_string()];
    let mut file = |path: &str, body: &str, reload: &str| {
        let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("/");
        out.push(format!("mkdir -p {dir}"));
        out.push(format!("cat > {path} <<'EOF'\n{body}\nEOF"));
        out.push(format!("chmod 644 {path}"));
        out.push(reload.to_string());
    };
    if !sysctl.is_empty() {
        file(SYSCTL, &sysctl.join("\n"), &format!("sysctl -p {SYSCTL}"));
    }
    if let Some(v) = journal {
        file(JOURNAL, &format!("[Journal]\nSystemMaxUse={v}M"), "systemctl restart systemd-journald");
    }
    if let Some(v) = oomd {
        file(
            OOMD,
            &format!("[Service]\nManagedOOMMemoryPressure=kill\nManagedOOMMemoryPressureLimit={v}%"),
            "systemctl daemon-reload",
        );
    }
    if out.len() == 1 {
        return Err(tr("Nothing to change"));
    }
    Ok(out.join("\n"))
}

/// Removes the files written by [`script`] and restores the remembered kernel values.
pub fn undo_script(previous: &BTreeMap<String, i64>) -> String {
    let mut out = vec!["set -e".to_string(), format!("rm -f {SYSCTL} {JOURNAL} {OOMD}")];
    out.extend(previous.iter().filter(|(k, _)| valid_key(k)).map(|(k, v)| format!("sysctl -w {k}={v}")));
    out.push("systemctl daemon-reload".into());
    out.push("systemctl restart systemd-journald".into());
    out.join("\n")
}

pub fn installed() -> bool {
    [SYSCTL, JOURNAL, OOMD].iter().any(|p| std::path::Path::new(p).exists())
}

/// Asks for the administrator password and runs the script.
pub fn run_as_admin(script: &str) -> Result<(), String> {
    ask_admin(script).map(drop)
}

/// The same with what the script prints.
pub fn ask_admin(script: &str) -> Result<String, String> {
    run("pkexec", &["/bin/sh", "-c", script]).map_err(|e| {
        if e.contains("dismissed") || e.contains("Not authorized") || e.contains("126") {
            tr("Not changed: administrator permission was not given.")
        } else {
            e
        }
    })
}

fn previous_path() -> PathBuf {
    crate::config::Config::path().with_file_name("previous-system-values.json")
}

pub fn load_previous() -> BTreeMap<String, i64> {
    std::fs::read_to_string(previous_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Remembers the original kernel values; the first value of a key is kept.
pub fn remember_previous(settings: &[Setting]) {
    let mut p = load_previous();
    for s in settings.iter().filter(|s| s.kind == SettingKind::Sysctl) {
        if let Some(v) = current(s) {
            p.entry(s.key.clone()).or_insert(v);
        }
    }
    if let Ok(t) = serde_json::to_string_pretty(&p) {
        let _ = std::fs::write(previous_path(), t);
    }
}

pub fn forget_previous() {
    let _ = std::fs::remove_file(previous_path());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::System;

    #[test]
    fn script_contains_only_checked_values() {
        let s = System::default().settings;
        let v = BTreeMap::from([("vm.swappiness".to_string(), 20), ("journal".into(), 500), ("oomd".into(), 40)]);
        let t = script(&s, &v).unwrap();
        assert!(t.contains("vm.swappiness = 20"));
        assert!(t.contains("SystemMaxUse=500M"));
        assert!(t.contains("ManagedOOMMemoryPressureLimit=40%"));
        assert!(!t.contains("dirty_ratio"));
        assert!(run("sh", &["-n", "-c", &t]).is_ok());
    }

    #[test]
    fn rejects_injection_and_out_of_range() {
        let mut s = System::default().settings[1].clone();
        assert!(script(&[s.clone()], &BTreeMap::from([(id(&s), 9999)])).is_err());
        s.key = "vm.x; rm -rf /".into();
        assert!(script(&[s.clone()], &BTreeMap::from([(id(&s), 10)])).is_err());
        let undo = undo_script(&BTreeMap::from([("vm.a$(id)".to_string(), 1), ("vm.swappiness".into(), 60)]));
        assert!(!undo.contains("$(id)") && undo.contains("sysctl -w vm.swappiness=60"));
    }

    #[test]
    fn reads_systemd_numbers() {
        assert_eq!(megabytes("500M"), Some(500));
        assert_eq!(megabytes("2G"), Some(2048));
        assert_eq!(percent("50%"), Some(50));
        assert_eq!(percent("2147483647"), Some(50));
        assert_eq!(percent("0"), None);
    }
}
