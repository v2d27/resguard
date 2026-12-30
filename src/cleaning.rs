//! What can be cleaned on the whole computer, and how much it frees.
//!
//! Tasks of the user are in the settings file. The ones for the administrator are fixed here: nothing that a file of the
//! user says may run as root, except a checked number.

use crate::config::{CleanAction, Cleanup};
use crate::units::run;
use std::path::Path;

/// Runs as root, together with the others that were chosen.
pub struct Task {
    pub key: &'static str,
    pub name: &'static str,
    pub help: &'static str,
    script: fn(&Cleanup) -> String,
    bytes: fn(&Cleanup) -> u64,
}

// A name like `app.2026.12.30` looks finished but may be the current one, so the last day stays.
const LOGS: &str = "find /var/log -xdev -type f ! -path '/var/log/journal/*' ! -path '/var/log/installer/*' ! -path '/var/log/audit/*' \
-mmin +1440 -regextype posix-extended -regex '.*[.](gz|xz|zst|old|[0-9]+)'";
const CRASHES: &str = "find /var/crash /var/lib/systemd/coredump -xdev -mindepth 1 -type f";

pub const TASKS: [Task; 5] = [
    Task {
        key: "journal",
        name: "System log",
        help: "Removes the oldest entries. The newest 200 MB stay.",
        // Only the closed parts of the log can be removed, so it starts a new one first.
        script: |c| format!("journalctl --rotate; journalctl --vacuum-size={}M", c.keep_log_mb),
        bytes: |c| folder("/var/log/journal").saturating_sub(c.keep_log_mb << 20),
    },
    Task {
        key: "logs",
        name: "Old log files",
        help: "Finished log files of programs in /var/log. The current ones stay.",
        script: |_| format!("{LOGS} -delete"),
        bytes: |_| found(LOGS),
    },
    Task {
        key: "packages",
        name: "Ubuntu package downloads",
        help: "Packages that are installed already. They are downloaded again when needed.",
        script: |_| "apt-get -o DPkg::Lock::Timeout=30 clean".into(),
        bytes: |_| folder("/var/cache/apt"),
    },
    Task {
        key: "snaps",
        name: "Old versions of store apps",
        help: "Ubuntu keeps the last version of every snap app after an update. Going back to it is not possible afterwards.",
        script: |_| "snap list --all | while read -r name _ revision _ _ notes; do case \",$notes,\" in \
*,disabled,*) snap remove \"$name\" --revision=\"$revision\" || exit 1 ;; esac; done"
            .into(),
        bytes: |_| {
            let file = |(name, revision): (String, String)| std::fs::metadata(format!("/var/lib/snapd/snaps/{name}_{revision}.snap"));
            old_snaps(&run("snap", &["list", "--all"]).unwrap_or_default()).into_iter().filter_map(|s| Some(file(s).ok()?.len())).sum()
        },
    },
    Task {
        key: "crashes",
        name: "Crash reports",
        help: "Details about programs that ended with an error. Only needed to report the problem.",
        script: |_| format!("{CRASHES} -delete"),
        bytes: |_| found(CRASHES),
    },
];

impl Task {
    pub fn bytes(&self, c: &Cleanup) -> u64 {
        (self.bytes)(c)
    }
}

/// Name and revision of the versions that are not used any more.
fn old_snaps(list: &str) -> Vec<(String, String)> {
    list.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let old = f.len() >= 6 && f[5].split(',').any(|n| n == "disabled");
            old.then(|| (f[0].to_string(), f[2].to_string()))
        })
        .collect()
}

fn folder(path: &str) -> u64 {
    // Folders that may not be read are left out, but the others still count.
    script_bytes(&format!("du -sxB1 -- '{path}' 2>/dev/null"))
}

fn found(find: &str) -> u64 {
    script_bytes(&format!("{find} -printf '%b\\n' 2>/dev/null | awk '{{ s += $1 * 512 }} END {{ printf \"%.0f\", s }}'"))
}

fn script_bytes(script: &str) -> u64 {
    run("sh", &["-c", &format!("{script}; true")]).ok().and_then(|t| parse_bytes(&t)).unwrap_or(0)
}

/// First word of an answer: `1234`, or like Docker `8.307GB`.
fn parse_bytes(text: &str) -> Option<u64> {
    let word = text.split_whitespace().next()?;
    let at = word.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(word.len());
    let factor = match &word[at..] {
        "" | "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((word[..at].parse::<f64>().ok()? * factor) as u64)
}

/// `None`: nobody can tell before.
pub fn own_bytes(a: &CleanAction) -> Option<u64> {
    if !a.size.is_empty() {
        return Some(run("sh", &["-c", &a.size]).ok().and_then(|t| parse_bytes(&t)).unwrap_or(0));
    }
    if a.paths.is_empty() {
        // Nothing to do for a tool that is not there.
        let tool = a.command.split_whitespace().next().unwrap_or_default();
        return if installed(tool) { None } else { Some(0) };
    }
    let home = crate::config::home();
    let full = a.paths.iter().map(|p| p.strip_prefix("~/").map_or(p.into(), |rest| home.join(rest)));
    let size = |p: std::path::PathBuf| run("du", &["-sB1", "--", p.to_str()?]).ok().and_then(|t| parse_bytes(&t));
    Some(full.filter(|p| p.exists()).filter_map(size).sum())
}

fn installed(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).exists())) || Path::new(tool).is_absolute()
}

/// One script for all chosen tasks, so that the password is asked for once. Prints a line per task: its key, and the
/// problem if there was one.
pub fn admin_script(tasks: &[&Task], c: &Cleanup) -> String {
    let mut s = "export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin\n".to_string();
    for t in tasks {
        let script = (t.script)(c);
        s += &format!("if m=$( {{ {script}; }} 2>&1 > /dev/null ); then echo {0}; else echo \"{0} $(echo \"$m\" | tail -n 1)\"; fi\n", t.key);
    }
    s
}

/// The answer of [`admin_script`] for one task. A task without an answer did not run.
pub fn result(answer: &str, key: &str) -> Result<(), String> {
    let line = answer.lines().find_map(|l| l.strip_prefix(key).filter(|r| r.is_empty() || r.starts_with(' ')));
    match line.map(str::trim) {
        Some("") => Ok(()),
        Some(problem) => Err(problem.into()),
        None => Err("stopped".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes() {
        assert_eq!(parse_bytes("4096\t/x\n"), Some(4096));
        assert_eq!(parse_bytes("8.307GB (44%)"), Some(8_307_000_000));
        assert_eq!(parse_bytes("12.5kB"), Some(12_500));
        assert_eq!((parse_bytes("0B"), parse_bytes(""), parse_bytes("lots")), (Some(0), None, None));
    }

    #[test]
    fn only_unused_snaps_are_old() {
        let list = "Name  Version  Rev  Tracking  Publisher  Notes\ncore22 2025 3129 latest/stable canonical** base,disabled\n\
            core22 2026 3140 latest/stable canonical** base\nfirefox 140 7 - mozilla** disabled\n";
        assert_eq!(old_snaps(list), [("core22".into(), "3129".into()), ("firefox".into(), "7".into())]);
    }

    #[test]
    fn the_administrator_runs_nothing_from_the_settings() {
        let mut c = Cleanup::default();
        c.actions[0].command = "evil".into();
        let all: Vec<&Task> = TASKS.iter().collect();
        let s = admin_script(&all, &c);
        assert!(!s.contains("evil") && s.contains("--vacuum-size=200M"));
        assert!(run("sh", &["-n", "-c", &s]).is_ok(), "{s}");
        // To try it as root in a container: CLEAN_SCRIPT=/tmp/clean.sh cargo test the_administrator
        if let Ok(file) = std::env::var("CLEAN_SCRIPT") {
            std::fs::write(file, &s).unwrap();
        }
        for place in ["/home", "/usr/lib", "volume"] {
            assert!(!s.contains(place), "{place} is not touched");
        }
    }

    #[test]
    fn every_task_tells_how_it_went() {
        let task = |key, script| Task { key, name: "", help: "", script, bytes: |_| 0 };
        let (good, bad) = (task("good", |_| "echo text".into()), task("bad", |_| "echo first >&2; echo no space >&2; false".into()));
        let answer = run("sh", &["-c", &admin_script(&[&bad, &good], &Cleanup::default())]).unwrap();
        assert_eq!(result(&answer, "good"), Ok(()));
        assert_eq!(result(&answer, "bad"), Err("no space".into()));
        assert!(result(&answer, "other").is_err());
    }

    /// The same search as for /var/log, in a folder of the test.
    #[test]
    fn current_logs_stay() {
        let d = std::env::temp_dir().join(format!("resguard-logs-{}", std::process::id()));
        std::fs::create_dir_all(d.join("journal")).unwrap();
        for f in ["syslog", "syslog.1", "syslog.2.gz", "app.log", "app.log.old", "v1.2-notes", "journal/x.1"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        assert_eq!(found(&LOGS.replace("/var/log", d.to_str().unwrap())), 0, "files of the last day stay");
        let find = LOGS.replace("/var/log", d.to_str().unwrap()).replace("-mmin +1440", "");
        assert!(found(&find) > 0);
        run("sh", &["-c", &format!("{find} -delete")]).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        let journal = d.join("journal/x.1").exists();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(left, ["app.log", "journal", "syslog", "v1.2-notes"]);
        assert!(journal);
    }
}
