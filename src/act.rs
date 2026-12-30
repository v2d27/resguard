//! Everything Resguard changes on request, in one place: what it does, which command it runs, and the way back.
//! Entries are also stored with the history for "Undo", so every value is checked again before it is used.

use crate::i18n::{tr, trf};
use crate::processes::{self as ps, Id};
use crate::units::run;
use crate::{duplicates, services, system};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Act {
    Mount { device: String, name: String },
    Unmount { device: String, name: String },
    Connect { id: String, name: String },
    Disconnect { id: String, name: String },
    Firewall { on: bool },
    /// start, stop, restart, pause, unpause, rm
    Container { verb: String, id: String, name: String },
    RemoveImage { id: String, name: String },
    Service { verb: String, name: String, user: bool },
    /// Every file with the equal one that stays.
    Trash { files: Vec<(PathBuf, PathBuf)> },
    Restore { files: Vec<PathBuf> },
    Pause { pid: i32, start: u64, name: String },
    Continue { pid: i32, start: u64, name: String },
}

use Act::*;

const CONTAINER: [&str; 6] = ["start", "stop", "restart", "pause", "unpause", "rm"];
/// More would make the history large. The files can still be restored in the trash itself.
const UNDO_FILES: usize = 300;

fn is_device(d: &str) -> bool {
    d.strip_prefix("/dev/").is_some_and(|n| !n.is_empty() && !n.contains("..") && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.+".contains(&b)))
}

fn is_hex(id: &str, more: &[u8]) -> bool {
    id.len() >= 12 && !id.starts_with('-') && id.bytes().all(|b| b.is_ascii_hexdigit() || more.contains(&b))
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn text(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

impl Act {
    fn is_valid(&self) -> bool {
        match self {
            Mount { device, .. } | Unmount { device, .. } => is_device(device),
            Connect { id, .. } | Disconnect { id, .. } => is_hex(id, b"-"),
            Container { verb, id, .. } => CONTAINER.contains(&verb.as_str()) && is_hex(id, b""),
            RemoveImage { id, .. } => is_hex(id.strip_prefix("sha256:").unwrap_or(id), b""),
            Trash { files } => files.iter().all(|(f, same)| f.is_absolute() && f != same),
            Restore { files } => files.iter().all(|f| f.is_absolute()),
            Pause { pid, .. } | Continue { pid, .. } => *pid > 1,
            Service { .. } | Firewall { .. } => true,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Mount { name, .. } => trf("Mount {}", &[name]),
            Unmount { name, .. } => trf("Unmount {}", &[name]),
            Connect { name, .. } => trf("Turn on the connection {}", &[name]),
            Disconnect { name, .. } => trf("Turn off the connection {}", &[name]),
            Firewall { on: true } => tr("Turn on the firewall"),
            Firewall { on: false } => tr("Turn off the firewall"),
            Container { verb, name, .. } => match verb.as_str() {
                "start" => trf("Start the container {}", &[name]),
                "stop" => trf("Stop the container {}", &[name]),
                "restart" => trf("Restart the container {}", &[name]),
                "pause" => trf("Pause the container {}", &[name]),
                "unpause" => trf("Continue the container {}", &[name]),
                _ => trf("Remove the container {}", &[name]),
            },
            RemoveImage { name, .. } => trf("Remove the image {}", &[name]),
            Service { verb, name, .. } => match verb.as_str() {
                "start" => trf("Start {}", &[name]),
                "stop" => trf("Stop {}", &[name]),
                "restart" => trf("Restart {}", &[name]),
                "reload" => trf("Let {} load its settings again", &[name]),
                "enable" => trf("Start {} together with Ubuntu", &[name]),
                "disable" => trf("Do not start {} together with Ubuntu", &[name]),
                _ => trf("Clear the failure of {}", &[name]),
            },
            Trash { files } if files.len() == 1 => trf("Move {} to the trash", &[&file_name(&files[0].0)]),
            Restore { files } if files.len() == 1 => trf("Bring {} back from the trash", &[&file_name(&files[0])]),
            Trash { files } => trf("Move {} files to the trash", &[&files.len().to_string()]),
            Restore { files } => trf("Bring {} files back from the trash", &[&files.len().to_string()]),
            Pause { name, .. } => trf("Pause {}", &[name]),
            Continue { name, .. } => trf("Continue {}", &[name]),
        }
    }

    /// What it means for the user, before it happens.
    pub fn effect(&self) -> String {
        match self {
            Mount { .. } => tr("The files on it can be used afterwards."),
            Unmount { .. } => tr("Programs cannot use the files on it any more. Nothing is deleted. It does not work while a program has a file open there."),
            Connect { .. } => tr("The computer uses this connection again."),
            Disconnect { .. } => tr("Everything that uses this connection is cut off, also a remote login to this computer. It stays off until you turn it on again or restart."),
            Firewall { on: true } => tr("New connections from outside are refused, also a remote login (SSH), unless a rule allows them. Your own connections to the outside keep working. Ports of Docker containers are not covered."),
            Firewall { on: false } => tr("Other computers in your network can reach every open port of this computer."),
            Container { verb, .. } => match verb.as_str() {
                "start" | "unpause" => tr("The programs in it run again."),
                "stop" => tr("The programs in it end. What they saved stays."),
                "restart" => tr("The programs in it end and start again. Connections to them are cut."),
                "pause" => tr("The programs in it stand still and keep their memory."),
                _ => tr("Everything that was changed inside the container is lost. Its volumes and its image stay."),
            },
            RemoveImage { .. } => tr("It has to be downloaded or built again when it is needed. Images that a container uses are not removed."),
            Service { verb, .. } => match verb.as_str() {
                "stop" => tr("What depends on it stops working until it runs again."),
                "restart" => tr("It is not available for a moment."),
                "disable" => tr("It keeps running now, but does not start with the computer any more."),
                "enable" => tr("It starts with the computer from now on."),
                _ => String::new(),
            },
            Trash { .. } => tr("One equal file of each stays. Every file is compared with it once more before it is moved. The space comes back when you empty the trash."),
            Restore { .. } => tr("They go back to the folders they were in. Files that exist there are not overwritten."),
            Pause { .. } => tr("It stands still and keeps its memory until it goes on."),
            Continue { .. } => tr("It goes on where it was."),
        }
    }

    /// Something is gone for good afterwards.
    pub fn loses(&self) -> bool {
        matches!(self, RemoveImage { .. }) || matches!(self, Container { verb, .. } if verb == "rm")
    }

    fn command(&self) -> Vec<String> {
        match self {
            Mount { device, .. } => text(&["udisksctl", "mount", "-b", device]),
            Unmount { device, .. } => text(&["udisksctl", "unmount", "-b", device]),
            Connect { id, .. } => text(&["nmcli", "connection", "up", "uuid", id]),
            Disconnect { id, .. } => text(&["nmcli", "connection", "down", "uuid", id]),
            Firewall { on: true } => text(&["ufw", "--force", "enable"]),
            Firewall { on: false } => text(&["ufw", "disable"]),
            Container { verb, id, .. } => text(&["docker", verb, &id[..12.min(id.len())]]),
            RemoveImage { id, .. } => text(&["docker", "image", "rm", id]),
            Service { verb, name, user } => text(&["systemctl", services::scope(*user), verb, "--", name]),
            Trash { .. } => text(&["gio", "trash", "--", "…"]),
            Restore { .. } => text(&["gio", "trash", "--restore", "…"]),
            Pause { pid, .. } => text(&["kill", "-STOP", &pid.to_string()]),
            Continue { pid, .. } => text(&["kill", "-CONT", &pid.to_string()]),
        }
    }

    /// For the preview and the history.
    pub fn shown(&self) -> String {
        let c = self.command().join(" ");
        if matches!(self, Firewall { .. }) { format!("sudo {c}") } else { c }
    }

    pub fn undo(&self) -> Option<Act> {
        Some(match self.clone() {
            Mount { device, name } => Unmount { device, name },
            Unmount { device, name } => Mount { device, name },
            Connect { id, name } => Disconnect { id, name },
            Disconnect { id, name } => Connect { id, name },
            Firewall { on } => Firewall { on: !on },
            Container { verb, id, name } => {
                let back = match verb.as_str() { "start" => "stop", "stop" => "start", "pause" => "unpause", "unpause" => "pause", _ => return None };
                Container { verb: back.into(), id, name }
            }
            Service { verb, name, user } => {
                let back = match verb.as_str() { "start" => "stop", "stop" => "start", "enable" => "disable", "disable" => "enable", _ => return None };
                Service { verb: back.into(), name, user }
            }
            Trash { files } if files.len() <= UNDO_FILES => Restore { files: files.into_iter().map(|f| f.0).collect() },
            Pause { pid, start, name } => Continue { pid, start, name },
            Continue { pid, start, name } => Pause { pid, start, name },
            Trash { .. } | Restore { .. } | RemoveImage { .. } => return None,
        })
    }

    /// May take long and may ask for a password: only on a thread. Returns what could not be done although the rest was.
    pub fn run(&self) -> Result<Option<String>, String> {
        if !self.is_valid() {
            return Err("not allowed".into());
        }
        let done = match self {
            // The only one that needs the whole right of the administrator: fixed words, nothing from outside.
            Firewall { .. } => return system::run_as_admin(&self.command().join(" ")).map(|()| None),
            Service { verb, name, user } => services::act(name, *user, verb),
            Pause { pid, start, .. } => ps::signal(Id { pid: *pid, start: *start }, libc::SIGSTOP),
            Continue { pid, start, .. } => ps::signal(Id { pid: *pid, start: *start }, libc::SIGCONT),
            Trash { files } => return trash(files),
            Restore { files } => return restore(files),
            _ => {
                let c = self.command();
                run(&c[0], &c[1..].iter().map(String::as_str).collect::<Vec<_>>()).map(drop)
            }
        };
        done.map(|()| None).map_err(|e| readable(&e))
    }
}

fn readable(e: &str) -> String {
    if ["authentication", "denied by", "not authorized", "NotAuthorized", "dismissed"].iter().any(|w| e.contains(w)) {
        return tr("Not changed: administrator permission was not given.");
    }
    if e.contains("busy") {
        return tr("A program still has files open on it. Close it and try again.");
    }
    e.to_string()
}

fn left_over(failed: Vec<String>, all: usize) -> Result<Option<String>, String> {
    match failed.first() {
        None => Ok(None),
        Some(first) if failed.len() == all => Err(first.clone()),
        Some(first) => Ok(Some(trf("{} files stayed: {}", &[&failed.len().to_string(), first]))),
    }
}

fn trash(files: &[(PathBuf, PathBuf)]) -> Result<Option<String>, String> {
    let never = AtomicBool::new(false);
    let one = |(file, same): &(PathBuf, PathBuf)| {
        if !duplicates::is_same(file, same, &never) {
            return Err(trf("{} has changed", &[&file.display().to_string()]));
        }
        let name = file.to_str().ok_or_else(|| tr("The name cannot be read."))?;
        run("gio", &["trash", "--", name]).map(drop)
    };
    left_over(files.iter().filter_map(|f| one(f).err()).collect(), files.len())
}

fn restore(files: &[PathBuf]) -> Result<Option<String>, String> {
    let list = run("gio", &["trash", "--list"])?;
    let place = |f: &PathBuf| list.lines().rev().find_map(|l| l.split_once('\t').filter(|(_, from)| *from == f.to_string_lossy()).map(|(at, _)| at));
    let one = |f: &PathBuf| {
        let at = place(f).ok_or_else(|| trf("{} is not in the trash any more", &[&f.display().to_string()]))?;
        run("gio", &["trash", "--restore", at]).map(drop)
    };
    left_over(files.iter().filter_map(|f| one(f).err()).collect(), files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Act> {
        let s = |t: &str| t.to_string();
        let mut v = vec![
            Mount { device: s("/dev/sdb1"), name: s("USB") }, Unmount { device: s("/dev/sdb1"), name: s("USB") },
            Connect { id: s("01234567-89ab-cdef-0123-456789abcdef"), name: s("Home") }, Disconnect { id: s("01234567-89ab-cdef-0123-456789abcdef"), name: s("Home") },
            Firewall { on: true }, Firewall { on: false }, RemoveImage { id: s("sha256:0123456789ab"), name: s("web") },
            Trash { files: vec![("/a".into(), "/b".into())] }, Restore { files: vec!["/a".into()] },
            Pause { pid: 5, start: 6, name: s("x") }, Continue { pid: 5, start: 6, name: s("x") },
        ];
        v.extend(CONTAINER.map(|c| Container { verb: s(c), id: s("0123456789abcdef"), name: s("web") }));
        v.extend(services::VERBS.map(|c| Service { verb: s(c), name: s("a.service"), user: true }));
        v
    }

    #[test]
    fn every_action_explains_itself_and_leads_back() {
        for a in all() {
            assert!(a.is_valid() && !a.title().is_empty() && !a.shown().is_empty(), "{a:?}");
            if let Some(u) = a.undo().filter(|u| !matches!(u, Restore { .. })) {
                assert_eq!(u.undo().as_ref(), Some(&a), "twice back is the same");
            }
            assert!(!(a.loses() && a.undo().is_some()));
            let stored: Act = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
            assert_eq!(stored, a);
        }
    }

    #[test]
    fn refuses_values_that_could_be_something_else() {
        let s = |t: &str| t.to_string();
        for bad in [
            Mount { device: s("--help"), name: s("") }, Unmount { device: s("/dev/../etc"), name: s("") }, Mount { device: s("/dev/a b"), name: s("") },
            Connect { id: s("--all-the-things"), name: s("") }, Container { verb: s("exec"), id: s("0123456789abcdef"), name: s("") },
            Container { verb: s("rm"), id: s("-f0123456789ab"), name: s("") }, RemoveImage { id: s("--force"), name: s("") },
            Trash { files: vec![("/a".into(), "/a".into())] }, Restore { files: vec!["-x".into()] }, Pause { pid: -1, start: 0, name: s("") },
        ] {
            assert_eq!(bad.run(), Err("not allowed".into()), "{bad:?}");
        }
        assert!(Service { verb: s("mask"), name: s("a.service"), user: true }.run().is_err());
    }
}
