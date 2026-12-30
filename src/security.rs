//! Who logged in, who used administrator rights, and which certificates run out.

use crate::connections::is_host;
use crate::finder::expand;
use crate::units::run;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    pub user: String,
    /// Terminal, or where the login came from.
    pub from: String,
    /// `2026-12-30 08:23`
    pub time: String,
    /// `None`: still logged in.
    pub until: Option<String>,
}

fn minute(iso: &str) -> Option<String> {
    let b = iso.as_bytes();
    (b.len() >= 16 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[..4].iter().all(u8::is_ascii_digit)).then(|| format!("{} {}", &iso[..10], &iso[11..16]))
}

/// Lines of `last` and `lastb` with `--time-format iso`.
fn parse_last(text: &str) -> Vec<Login> {
    text.lines().filter_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let at = w.iter().position(|x| minute(x).is_some())?;
        // "wtmp begins …" has no terminal.
        if at < 2 || w[0].ends_with("tmp") {
            return None;
        }
        let rest = &w[at + 1..];
        Some(Login {
            user: w[0].into(),
            // The place it came from is behind the terminal, when there is one.
            from: if w[0] == "reboot" { String::new() } else { w[at - 1].into() },
            time: minute(w[at])?,
            until: match rest { ["still", ..] => None, ["-", end, ..] => Some(minute(end).unwrap_or_default()), _ => Some(String::new()) },
        })
    }).collect()
}

pub fn logins() -> Vec<Login> {
    run("last", &["-n", "40", "-w", "--time-format", "iso"]).map(|t| parse_last(&t)).unwrap_or_default()
}

/// Accounts that may become administrator.
pub fn administrators() -> Vec<String> {
    let mut v: Vec<String> = ["sudo", "admin", "wheel"].iter().filter_map(|g| run("getent", &["group", g]).ok())
        .flat_map(|t| t.trim().rsplit(':').next().unwrap_or("").split(',').filter(|u| !u.is_empty()).map(String::from).collect::<Vec<_>>()).collect();
    v.sort();
    v.dedup();
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sudo {
    pub time: String,
    pub user: String,
    /// Only the name: the rest of a command can hold a password.
    pub program: String,
    pub refused: bool,
}

/// `2026-12-30T08:11:02+07:00 pc sudo[12]:   me : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/apt update`
fn parse_sudo(text: &str) -> Vec<Sudo> {
    text.lines().filter_map(|l| {
        let (head, rest) = l.split_once("]: ").or_else(|| l.split_once("sudo: "))?;
        let time = minute(head.split(' ').next()?)?;
        let (user, what) = rest.trim().split_once(" : ")?;
        let command = what.split_once("COMMAND=")?.1;
        let program = command.split(' ').next()?.rsplit('/').next()?.to_string();
        let refused = ["incorrect password", "NOT in sudoers", "not allowed"].iter().any(|r| what.split("COMMAND=").next().unwrap_or("").contains(r));
        Some(Sudo { time, user: user.into(), program, refused })
    }).collect()
}

const SUDO_LOG: [&str; 9] = ["--no-pager", "--quiet", "-r", "-n", "60", "-o", "short-iso", "--since=-30d", "_COMM=sudo"];

/// `None`: this account may not read the log.
pub fn sudo() -> Option<Vec<Sudo>> {
    crate::logs::may_read().then(|| run("journalctl", &SUDO_LOG).map(|t| parse_sudo(&t)).unwrap_or_default())
}

/// Wrong passwords and the use of administrator rights. Fixed words, nothing from outside.
pub fn as_admin() -> Result<(Vec<Login>, Vec<Sudo>), String> {
    let script = format!("export LC_ALL=C PATH=/usr/bin:/bin; lastb -n 60 -w --time-format iso 2> /dev/null; echo ======; journalctl {}", SUDO_LOG.join(" "));
    let text = crate::system::ask_admin(&script)?;
    let (failed, sudo) = text.split_once("======\n").unwrap_or((&text, ""));
    Ok((parse_last(failed), parse_sudo(sudo)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Certificate {
    /// File, or name of the server.
    pub place: String,
    pub subject: String,
    pub until: String,
    /// `None`: nobody could read it.
    pub days_left: Option<i64>,
}

const FOLDERS: [&str; 4] = ["/etc/ssl/localcerts", "/etc/nginx/ssl", "/etc/apache2/ssl", "/usr/local/share/ca-certificates"];
const MOST: usize = 60;

/// Days since 1970 of a date in the calendar.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `notAfter=Mar 27 23:42:09 2027 GMT` and `subject=CN = example.org`
fn parse_certificate(place: &str, text: &str, now: i64) -> Certificate {
    let line = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").trim();
    let w: Vec<&str> = line("notAfter=").split_whitespace().collect();
    let end = || {
        let month = "JanFebMarAprMayJunJulAugSepOctNovDec".find(w.first()?)? as i64 / 3 + 1;
        let (d, y): (i64, i64) = (w.get(1)?.parse().ok()?, w.get(3)?.parse().ok()?);
        Some((format!("{y:04}-{month:02}-{d:02}"), days(y, month, d) - now.div_euclid(86400)))
    };
    let (until, left) = end().map_or((String::new(), None), |(u, l)| (u, Some(l)));
    let subject = line("subject=");
    let name = subject.split("CN").nth(1).map_or(subject, |n| n.trim_start_matches([' ', '=']).split(',').next().unwrap_or("")).trim();
    Certificate { place: place.into(), subject: name.into(), until, days_left: left }
}

const SHOW: [&str; 4] = ["x509", "-noout", "-enddate", "-subject"];

fn of_file(path: &PathBuf) -> Option<Certificate> {
    let name = path.to_str()?;
    let text = run("openssl", &[&SHOW[..], &["-in", name]].concat()).unwrap_or_default();
    Some(parse_certificate(name, &text, crate::history::now()))
}

fn of_server(place: &str) -> Option<Certificate> {
    let (host, port) = place.rsplit_once(':').filter(|(_, p)| p.parse::<u16>().is_ok()).unwrap_or((place, "443"));
    if !is_host(host) {
        return None;
    }
    let to = format!("{host}:{port}");
    let answer = Command::new("timeout").args(["8", "openssl", "s_client", "-connect", &to, "-servername", host])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let mut show = Command::new("openssl").args(SHOW).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // Without a certificate in the answer the text stays empty.
    let _ = show.stdin.take()?.write_all(&answer.stdout);
    let text = String::from_utf8_lossy(&show.wait_with_output().ok()?.stdout).into_owned();
    Some(parse_certificate(place, &text, crate::history::now()))
}

/// Files in the usual folders of web servers, and the files, folders and servers of the list.
pub fn certificates(list: &[String]) -> Vec<Certificate> {
    let is_file = |s: &&String| s.starts_with(['/', '~']);
    let mut files: Vec<PathBuf> = vec![];
    for p in FOLDERS.iter().map(PathBuf::from).chain(list.iter().filter(is_file).map(|s| expand(s))) {
        match std::fs::read_dir(&p) {
            Ok(d) => files.extend(d.flatten().map(|e| e.path()).filter(|f| f.extension().is_some_and(|e| e == "pem" || e == "crt" || e == "cer"))),
            Err(_) if FOLDERS.iter().any(|f| p == PathBuf::from(f)) => {}
            Err(_) => files.push(p),
        }
    }
    files.sort();
    files.dedup();
    let mut v: Vec<Certificate> = files.iter().take(MOST).filter_map(of_file).collect();
    v.extend(list.iter().filter(|s| !is_file(s)).take(MOST).filter_map(|s| of_server(s)));
    v.sort_by_key(|c| c.days_left.unwrap_or(i64::MIN));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_logins() {
        let t = "me   tty2  tty2  2026-12-29T10:43:26+07:00   still logged in\nme  pts/2  192.0.2.7  2026-12-30T08:23:15+07:00 - 2026-12-30T09:23:15+07:00  (01:00)\n\
                 reboot system boot 6.8.0 2026-12-28T10:43:26+07:00   still running\n\nwtmp begins 2026-05-22T16:31:36+07:00\n";
        let v = parse_last(t);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].from.as_str(), &v[0].until), ("tty2", &None));
        assert_eq!((v[1].from.as_str(), v[1].until.as_deref()), ("192.0.2.7", Some("2026-12-30 09:23")));
        assert_eq!(v[2].user, "reboot");
    }

    #[test]
    fn never_shows_the_arguments_of_a_command() {
        let t = "2026-12-30T08:11:02+07:00 pc sudo[12]:       me : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/mysql -psecret\n\
                 2026-12-30T08:12:02+07:00 pc sudo[13]:   eve : 3 incorrect password attempts ; TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/cat /etc/shadow\n\
                 2026-12-30T08:12:03+07:00 pc sudo[13]: pam_unix(sudo:session): session opened for user root\n";
        let v = parse_sudo(t);
        assert_eq!(v.iter().map(|s| (s.user.as_str(), s.program.as_str(), s.refused)).collect::<Vec<_>>(), [("me", "mysql", false), ("eve", "cat", true)]);
        assert!(!format!("{v:?}").contains("secret"));
    }

    #[test]
    fn counts_the_days_of_a_certificate() {
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1), days(2026, 12, 30)), (0, 11_017, 20_817));
        let c = parse_certificate("a.org", "notAfter=Jan  9 23:42:09 2027 GMT\nsubject=C = SG, CN = a.org, O = A\n", 20_817 * 86400 + 5);
        assert_eq!((c.until.as_str(), c.days_left, c.subject.as_str()), ("2027-01-09", Some(10), "a.org"));
        assert_eq!(parse_certificate("x", "", 0).days_left, None);
        assert!(of_server("-connect").is_none());
    }
}
