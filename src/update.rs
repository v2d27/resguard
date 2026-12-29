//! Looks once a day whether GitHub has a newer release, and installs it when the user asks for it.

use crate::config::home;
use crate::units::run;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RELEASES: &str = "https://github.com/v2d27/resguard/releases";
const DAY: u64 = 24 * 60 * 60;
/// After a look without an answer, for example without a connection right after the login.
const RETRY: Duration = Duration::from_secs(60 * 60);

/// `YYYYMMdd-HHmm`. Such a text is also safe as a part of an address or a command.
fn is_release(text: &str) -> bool {
    let digits = |t: &str, n| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
    text.split_once('-').is_some_and(|(day, time)| digits(day, 8) && digits(time, 4))
}

/// False for a copy that was built from the source code without a release number.
pub fn is_a_release(version: &str) -> bool {
    release_of(version).is_some()
}

/// The release a version is based on: `20261229-1100-3-gabc` was built 3 commits after `20261229-1100`.
fn release_of(version: &str) -> Option<&str> {
    version.get(..13).filter(|t| is_release(t) && matches!(version.as_bytes().get(13), None | Some(b'-')))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What the last look has found. Kept in a file, so that a restart does not ask again.
#[derive(Default, Debug)]
pub struct Updates {
    checked: u64,
    latest: Option<String>,
    tried: Option<Instant>,
}

impl Updates {
    fn path() -> PathBuf {
        let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/state"));
        base.join("resguard/update")
    }

    fn parse(text: &str) -> Self {
        let mut words = text.split_whitespace();
        Self {
            checked: words.next().and_then(|w| w.parse().ok()).unwrap_or(0),
            latest: words.next().filter(|w| is_release(w)).map(Into::into),
            tried: None,
        }
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::path()).unwrap_or_default())
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))?;
        std::fs::write(path, format!("{} {}\n", self.checked, self.latest.as_deref().unwrap_or("")))
    }

    fn is_due(&self, now: u64) -> bool {
        // The difference in both directions: a clock that was wrong must not stop the check for years.
        now.abs_diff(self.checked) >= DAY && self.tried.is_none_or(|t| t.elapsed() >= RETRY)
    }

    /// True when it is time to look again.
    pub fn due(&self) -> bool {
        self.is_due(now())
    }

    /// The caller looks now.
    pub fn start(&mut self) {
        self.tried = Some(Instant::now());
    }

    /// Seconds since 1970 of the last answer, and the newest release at that time.
    pub fn last(&self) -> Option<(i64, &str)> {
        self.latest.as_deref().filter(|_| self.checked > 0).map(|l| (self.checked as i64, l))
    }

    pub fn found(&mut self, latest: String) {
        self.checked = now();
        self.latest = Some(latest);
        if let Err(e) = self.save(&Self::path()) {
            eprintln!("resguard: time of the update check not saved: {e}");
        }
    }

    /// The release to offer. Nothing for a program that was built without a release number.
    pub fn newer_than(&self, version: &str) -> Option<&str> {
        // Year first and always the same length: the order of the text is the order in time.
        self.latest.as_deref().filter(|l| release_of(version).is_some_and(|v| *l > v))
    }
}

/// Asks GitHub for the newest release. The page of the newest release forwards to its number;
/// nothing about this computer is sent.
pub fn latest() -> Result<String, String> {
    let page = format!("{RELEASES}/latest");
    let target = run("curl", &["-fsS", "--max-time", "20", "-o", "/dev/null", "-w", "%{redirect_url}", &page])?;
    release_in(&target).map(Into::into)
}

/// For a short time after a release GitHub may still forward to the list without a number. That is
/// not an answer: it must not count as the look of this day.
fn release_in(address: &str) -> Result<&str, String> {
    let last = address.trim().rsplit('/').next().unwrap_or("");
    if is_release(last) { Ok(last) } else { Err(format!("no release number in \"{}\"", address.trim())) }
}

/// Runs the installer of a release, which also restarts Resguard, and opens the window again.
/// Comes back only when that failed.
pub fn install(release: &str) -> Result<(), String> {
    if !is_release(release) {
        return Err(format!("\"{release}\" is not a release"));
    }
    // A service of its own: as a part of Resguard it would be stopped together with it.
    let files = format!("--setenv=RESGUARD_RELEASES={RELEASES}/download/{release}");
    let script = "set -o pipefail; curl -fsSL --retry 3 \"$RESGUARD_RELEASES/install.sh\" | bash && \"$HOME/.local/bin/resguard\" open";
    run("systemd-run", &["--user", "--collect", "--quiet", "--wait", "--unit=resguard-upgrade", &files, "bash", "-c", script])
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_release_numbers() {
        assert!(is_release("20261229-1100"));
        for bad in ["", "releases", "v1.2.3", "20261229", "20261229-11", "20261229-110a", "2026122９-1100", "20261229-1100;id", "20261229-1100-1"] {
            assert!(!is_release(bad), "{bad}");
        }
        assert_eq!(release_of("20261229-1100"), Some("20261229-1100"));
        assert_eq!(release_of("20261229-1100-3-gabc1234-dirty"), Some("20261229-1100"));
        assert_eq!(release_of("20261229-11005"), None);
        assert_eq!(release_of("development"), None);
        assert_eq!(release_of("2329fec"), None);
    }

    #[test]
    fn reads_the_answer_of_github() {
        assert_eq!(release_in("https://github.com/v2d27/resguard/releases/tag/20261229-1125\n"), Ok("20261229-1125"));
        assert!(release_in("https://github.com/v2d27/resguard/releases").is_err());
        assert!(release_in("").is_err());
    }

    #[test]
    fn offers_only_newer_releases() {
        let u = Updates::parse("1 20261229-1100");
        assert_eq!(u.newer_than("20261228-2359"), Some("20261229-1100"));
        assert_eq!(u.newer_than("20261229-1059-2-gabc1234"), Some("20261229-1100"));
        assert_eq!(u.newer_than("20261229-1100"), None);
        assert_eq!(u.newer_than("20270101-0000"), None);
        assert_eq!(u.newer_than("development"), None);
        assert_eq!(Updates::parse("1").newer_than("20200101-0000"), None);
        assert_eq!(Updates::parse("1 $(id)").newer_than("20200101-0000"), None);
    }

    #[test]
    fn looks_once_a_day() {
        let mut u = Updates::parse("1000000 20261229-1100");
        assert!(!u.is_due(1_000_000 + DAY - 1));
        assert!(u.is_due(1_000_000 + DAY));
        assert!(u.is_due(1_000_000 - DAY), "the clock was wrong");
        assert!(Updates::parse("").is_due(now()), "never looked");
        assert!(u.is_due(1_000_000 + DAY));
        u.start();
        assert!(!u.is_due(1_000_000 + DAY), "a failed look is not repeated right away");
    }

    #[test]
    fn remembers_the_result() {
        let path = std::env::temp_dir().join(format!("resguard-test-{}/update", std::process::id()));
        Updates { checked: 5, latest: Some("20261229-1100".into()), tried: None }.save(&path).unwrap();
        let u = Updates::parse(&std::fs::read_to_string(&path).unwrap());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        assert_eq!((u.checked, u.latest.as_deref()), (5, Some("20261229-1100")));
    }
}
