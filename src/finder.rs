//! Finds folders that developer tools create again (`node_modules`, `.terraform`, …) on all disks,
//! and removes the ones the user chose.
//!
//! Rules that protect work: only folders of the user, never through a link or into another disk,
//! nothing that belongs to an installed tool, that git tracks, that a program uses now, or that
//! holds a Terraform state. All of it is checked again right before a folder is removed.

use crate::config::{Developer, FolderKind};
use crate::units::glob;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{Metadata, read_dir, read_to_string, symlink_metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// Why a folder is shown but cannot be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Keep {
    InUse,
    Tracked,
    State,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub path: PathBuf,
    /// Position in `Developer::kinds`.
    pub kind: usize,
    pub size: u64,
    /// Newest change in the project around it, seconds since 1970.
    pub used: i64,
    pub keep: Option<Keep>,
    /// Nobody knows what was installed: no list of packages beside it.
    pub no_recipe: bool,
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

/// Mount points of real disks that can be written.
pub fn disks() -> Vec<PathBuf> {
    parse_mounts(&read_to_string("/proc/self/mounts").unwrap_or_default())
}

fn unescape(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn parse_mounts(text: &str) -> Vec<PathBuf> {
    const REAL: [&str; 13] = [
        "ext2", "ext3", "ext4", "xfs", "btrfs", "zfs", "f2fs", "jfs", "ntfs", "ntfs3", "fuseblk", "exfat", "bcachefs",
    ];
    let mut seen = HashSet::new();
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            let (source, target, kind, options) = (f.first()?, f.get(1)?, f.get(2)?, f.get(3)?);
            let writable = options.split(',').next() == Some("rw");
            // One disk mounted at two places is only searched once.
            (writable && REAL.contains(kind) && seen.insert(source.to_string())).then(|| unescape(target).into())
        })
        .collect()
}

/// All mount points, also the ones without a disk.
fn mount_points() -> Vec<PathBuf> {
    let text = read_to_string("/proc/self/mounts").unwrap_or_default();
    text.lines().filter_map(|l| Some(unescape(l.split(' ').nth(1)?).into())).collect()
}

fn has(dir: &Path, patterns: &[String]) -> bool {
    patterns.iter().any(|p| match p.contains('*') {
        false => dir.join(p).exists(),
        true => read_dir(dir).into_iter().flatten().flatten().any(|e| glob(p, &e.file_name().to_string_lossy())),
    })
}

/// The kind a folder belongs to, judged by its name and by what is in and beside it.
pub fn kind_of(path: &Path, kinds: &[FolderKind]) -> Option<usize> {
    let name = path.file_name()?.to_str()?;
    let parent = path.parent()?;
    kinds.iter().position(|k| {
        k.folders.iter().any(|f| f == name)
            && (k.beside.is_empty() || has(parent, &k.beside))
            && (k.inside.is_empty() || has(path, &k.inside))
    })
}

/// Folders where programs are installed: what is in there is not a project.
fn holds_tools(path: &Path, home: &Path, skip: &[PathBuf]) -> bool {
    let in_home = path.strip_prefix(home).ok();
    // ~/.vscode, ~/.nvm, ~/.cache, ~/snap …
    in_home.is_some_and(|r| {
        r.components().count() == 1 && (r.as_os_str().as_bytes().starts_with(b".") || r == Path::new("snap"))
    }) || ["/proc", "/sys", "/dev", "/run", "/snap", "/usr", "/boot", "/etc", "/var/lib/docker", "/var/lib/snapd", "/tmp/.X11-unix"]
        .iter()
        .any(|p| path == Path::new(p))
        || path.file_name().is_some_and(|n| n == ".git" || n == "lost+found" || n == ".Trash" || n.as_bytes().starts_with(b".Trash-"))
        || skip.iter().any(|s| s == path)
}

pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => crate::config::home().join(rest),
        None => path.into(),
    }
}

/// Lets the desktop go first: this thread only gets what others leave over.
pub fn work_in_background() {
    // SAFETY: plain system calls for the calling thread; failure only means normal speed.
    unsafe {
        let me = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, me, 19);
        const ONLY_THIS: i32 = 1;
        const IDLE: i32 = 3 << 13;
        libc::syscall(libc::SYS_ioprio_set, ONLY_THIS, 0, IDLE);
    }
}

/// Space on the disk. Files with several names count once.
pub fn size_of(path: &Path, stop: &AtomicBool) -> u64 {
    let mut seen = HashSet::new();
    let mut total = 0;
    let mut open = vec![path.to_path_buf()];
    while let Some(dir) = open.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for e in read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.nlink() > 1 && !m.is_dir() && !seen.insert(e.ino()) {
                continue;
            }
            total += m.blocks() * 512;
            if m.is_dir() {
                open.push(e.path());
            }
        }
    }
    total
}

/// A state file outside `.terraform` that describes something real would be lost for good.
fn holds_state(dir: &Path) -> bool {
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        for e in read_dir(&d).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name();
            if t.is_dir() {
                // Providers are huge, and the file in there only names the place of the state.
                if name != ".terraform" && name != ".git" {
                    open.push(e.path());
                }
            } else if name.as_bytes().ends_with(b".tfstate") {
                // Terraform leaves a file without any content behind while it locks a state.
                let empty = read_to_string(e.path()).is_ok_and(|t| {
                    t.is_empty() || serde_json::from_str::<serde_json::Value>(&t)
                        .is_ok_and(|v| v.get("resources").and_then(|r| r.as_array()).is_some_and(Vec::is_empty))
                });
                if !empty {
                    return true;
                }
            }
        }
    }
    false
}

fn tracked_by_git(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return false };
    if !path.ancestors().skip(1).any(|a| a.join(".git").exists()) {
        return false;
    }
    let out = Command::new("git")
        // The settings of a project may name programs; they are not needed here.
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-C"])
        .arg(parent)
        .args(["ls-files", "-z", "--"])
        .arg(name)
        .output();
    out.is_ok_and(|o| !o.stdout.is_empty())
}

/// Folders and programs that running processes of the user stand in or were started from.
fn places_in_use() -> Vec<PathBuf> {
    let mut v = vec![];
    for e in read_dir("/proc").into_iter().flatten().flatten() {
        if e.file_name().as_bytes().first().is_some_and(u8::is_ascii_digit) {
            for link in ["exe", "cwd"] {
                if let Ok(p) = std::fs::read_link(e.path().join(link)) {
                    v.push(p);
                }
            }
            // Scripts: `node …/node_modules/.bin/vite`
            let args = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
            v.extend(args.split(|b| *b == 0).take(4).filter(|a| a.starts_with(b"/")).map(|a| PathBuf::from(std::ffi::OsStr::from_bytes(a))));
        }
    }
    v
}

fn keep(path: &Path, kind: &FolderKind, in_use: &[PathBuf]) -> Option<Keep> {
    if in_use.iter().any(|p| p.starts_with(path)) {
        Some(Keep::InUse)
    } else if kind.folders.iter().any(|f| f == ".terragrunt-cache") && holds_state(path) {
        Some(Keep::State)
    } else if tracked_by_git(path) {
        Some(Keep::Tracked)
    } else {
        None
    }
}

/// Newest change of the files directly in the project.
fn last_used(path: &Path) -> i64 {
    let Some(parent) = path.parent() else { return 0 };
    let files = read_dir(parent).into_iter().flatten().flatten().filter(|e| e.path() != path);
    files
        .filter_map(|e| e.metadata().ok())
        .chain(symlink_metadata(path))
        .map(|m: Metadata| m.mtime())
        .max()
        .unwrap_or(0)
}

/// Searches all disks. `progress` gets the folder that is searched now, `found` every result.
pub fn find(c: &Developer, roots: &[PathBuf], home: &Path, stop: &AtomicBool, mut progress: impl FnMut(&Path), mut found: impl FnMut(Found)) {
    let me = uid();
    let skip: Vec<PathBuf> = c.skip.iter().map(|s| expand(s)).collect();
    let in_use = places_in_use();
    for root in roots {
        let Ok(device) = symlink_metadata(root).map(|m| m.dev()) else { continue };
        let mut open = vec![root.clone()];
        while let Some(dir) = open.pop() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            progress(&dir);
            for e in read_dir(&dir).into_iter().flatten().flatten() {
                // Links are not folders here, so they are never followed.
                if !e.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let path = e.path();
                let Ok(m) = symlink_metadata(&path) else { continue };
                if m.dev() != device || holds_tools(&path, home, &skip) {
                    continue;
                }
                match kind_of(&path, &c.kinds).filter(|_| m.uid() == me) {
                    Some(kind) => {
                        let k = &c.kinds[kind];
                        found(Found {
                            kind,
                            size: size_of(&path, stop),
                            used: last_used(&path),
                            keep: keep(&path, k, &in_use),
                            no_recipe: !k.recipe.is_empty() && !path.parent().is_some_and(|p| has(p, &k.recipe)),
                            path,
                        });
                    }
                    None => open.push(path),
                }
            }
        }
    }
}

/// Removes one folder for good. Everything is checked again: the search may be hours old.
pub fn remove(f: &Found, c: &Developer) -> Result<(), String> {
    let real = f.path.canonicalize().map_err(|e| e.to_string())?;
    let m = symlink_metadata(&f.path).map_err(|e| e.to_string())?;
    if real != f.path || !m.is_dir() || m.uid() != uid() || kind_of(&f.path, &c.kinds) != Some(f.kind) {
        return Err("the folder has changed".into());
    }
    if let Some(k) = keep(&f.path, &c.kinds[f.kind], &places_in_use()) {
        return Err(match k {
            Keep::InUse => "a program is using it",
            Keep::Tracked => "git tracks files in it",
            Keep::State => "it holds a Terraform state",
        }
        .into());
    }
    if mount_points().iter().any(|p| p.starts_with(&f.path)) {
        return Err("another disk is mounted in it".into());
    }
    // The chosen workspace is kept: without it the next command would work on the default one.
    let workspace = f.path.join("environment");
    let chosen = (f.path.file_name().is_some_and(|n| n == ".terraform"))
        .then(|| read_to_string(&workspace).ok())
        .flatten()
        .filter(|w| !w.trim().is_empty() && w.trim() != "default");
    let result = std::fs::remove_dir_all(&f.path).map_err(|e| e.to_string());
    if let Some(w) = chosen {
        std::fs::create_dir_all(&f.path).and_then(|_| std::fs::write(&workspace, w)).map_err(|e| e.to_string())?;
    }
    result
}

/// Sizes of all folders below `root`, and its biggest files.
pub struct Usage {
    pub root: PathBuf,
    folders: HashMap<PathBuf, u64>,
    /// Biggest first.
    pub files: Vec<(PathBuf, u64)>,
    /// Folders of other users could not be read.
    pub locked: bool,
}

impl Usage {
    const FILES: usize = 30;
    /// Smaller folders are not remembered; there are far too many.
    const SMALLEST: u64 = 5 << 20;

    pub fn measure(root: &Path, stop: &AtomicBool, progress: &mut dyn FnMut(&Path)) -> Self {
        let device = symlink_metadata(root).map(|m| m.dev()).unwrap_or(0);
        let mut u = Usage { root: root.into(), folders: HashMap::new(), files: vec![], locked: false };
        u.walk(root, device, &mut HashSet::new(), stop, progress);
        u
    }

    /// All disks, with the rights of the administrator. `None` without the password.
    pub fn measure_as_admin(disks: &[PathBuf], stop: &AtomicBool, progress: &mut dyn FnMut(&Path)) -> Option<Self> {
        // Only programs of the system: Resguard itself could be replaced by every program of the user.
        const SCRIPT: &str = "export LC_ALL=C PATH=/usr/bin:/bin; renice -n 19 $$ > /dev/null; ionice -c 3 -p $$; \
du -x0B1 -t 5M -- \"$@\" 2> /dev/null || [ $? = 1 ] || exit; printf '\\0'; \
find \"$@\" -xdev -type f -size +20M -printf '%D:%i %b\\t%p\\0' 2> /dev/null";
        let mut child = Command::new("pkexec").args(["/bin/sh", "-c", SCRIPT, "sh"]).args(disks)
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
        let u = Self::read(std::io::BufReader::new(child.stdout.take()?), disks, stop, progress);
        // After a stop the programs end when they cannot write any more; nobody waits for that here.
        std::thread::spawn(move || child.wait());
        u
    }

    /// `size TAB folder NUL` …, an empty record, then `disk:file blocks TAB path NUL` …
    fn read(from: impl std::io::BufRead, disks: &[PathBuf], stop: &AtomicBool, progress: &mut dyn FnMut(&Path)) -> Option<Self> {
        let mut u = Usage { root: "/".into(), folders: HashMap::new(), files: vec![], locked: false };
        let (mut in_files, mut seen) = (false, HashSet::new());
        for record in from.split(0) {
            let Ok(record) = record else { break };
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Some(tab) = record.iter().position(|b| *b == b'\t') else {
                in_files = true;
                continue;
            };
            let number = String::from_utf8_lossy(&record[..tab]);
            let path = PathBuf::from(std::ffi::OsStr::from_bytes(&record[tab + 1..]));
            if !in_files {
                progress(&path);
                u.folders.insert(path, number.parse().unwrap_or(0));
            } else if let Some((id, blocks)) = number.split_once(' ')
                && seen.insert(id.to_string()) {
                    u.files.push((path, blocks.parse::<u64>().unwrap_or(0) * 512));
                }
        }
        if u.folders.is_empty() {
            return None;
        }
        u.files.sort_by_key(|f| std::cmp::Reverse(f.1));
        u.files.truncate(Self::FILES);
        // `du` counts every disk for itself: the folders above it hold it too.
        for d in disks {
            let size = u.size(d);
            for above in d.ancestors().skip(1) {
                *u.folders.entry(above.into()).or_default() += size;
            }
        }
        Some(u)
    }

    fn walk(&mut self, dir: &Path, device: u64, seen: &mut HashSet<u64>, stop: &AtomicBool, progress: &mut dyn FnMut(&Path)) -> u64 {
        if stop.load(Ordering::Relaxed) {
            return 0;
        }
        progress(dir);
        let mut total = 0;
        let entries = read_dir(dir);
        self.locked |= entries.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
        for e in entries.into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.dev() != device || (m.nlink() > 1 && !m.is_dir() && !seen.insert(e.ino())) {
                continue;
            }
            let size = m.blocks() * 512;
            total += size;
            if m.is_dir() {
                total += self.walk(&e.path(), device, seen, stop, progress);
            } else if size > self.files.get(Self::FILES - 1).map_or(1 << 20, |f| f.1) {
                let at = self.files.partition_point(|f| f.1 >= size);
                self.files.insert(at, (e.path(), size));
                self.files.truncate(Self::FILES);
            }
        }
        if total >= Self::SMALLEST || dir == self.root {
            self.folders.insert(dir.into(), total);
        }
        total
    }

    pub fn size(&self, dir: &Path) -> u64 {
        self.folders.get(dir).copied().unwrap_or(0)
    }

    /// Folders directly in `dir`, biggest first.
    pub fn children(&self, dir: &Path) -> Vec<(PathBuf, u64)> {
        let mut v: Vec<_> = self.folders.iter().filter(|(p, _)| p.parent() == Some(dir) && *p != dir).map(|(p, s)| (p.clone(), *s)).collect();
        v.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};
    use std::os::unix::fs::symlink;

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp(name: &str) -> Temp {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("resguard-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        create_dir_all(&d).unwrap();
        Temp(d)
    }

    fn file(root: &Path, path: &str, text: &str) {
        let p = root.join(path);
        create_dir_all(p.parent().unwrap()).unwrap();
        write(p, text).unwrap();
    }

    fn search(root: &Path) -> Vec<Found> {
        let mut v = vec![];
        find(&Developer::default(), &[root.into()], root, &AtomicBool::new(false), |_| {}, |f| v.push(f));
        v.sort_by(|a, b| a.path.cmp(&b.path));
        v
    }

    fn names(root: &Path, v: &[Found]) -> Vec<String> {
        v.iter().map(|f| f.path.strip_prefix(root).unwrap().display().to_string()).collect()
    }

    #[test]
    fn finds_only_what_tools_can_make_again() {
        let t = temp("find");
        let r = &t.0;
        file(r, "web/package.json", "{}");
        file(r, "web/node_modules/a/node_modules/b/index.js", "x");
        file(r, "photos/node_modules/holiday.jpg", "no package.json beside it");
        file(r, "rust/Cargo.toml", "");
        file(r, "rust/target/debug/app", "x");
        file(r, "docs/target/plan.txt", "not a build");
        file(r, "infra/.terraform/providers/aws", "x");
        file(r, "py/.venv/pyvenv.cfg", "");
        file(r, "py2/venv/pyvenv.cfg", "");
        file(r, "py2/requirements-dev.txt", "");
        file(r, "notes/venv/readme.txt", "no environment");
        file(r, ".nvm/tool/package.json", "{}");
        file(r, ".nvm/tool/node_modules/x/i.js", "installed tool");
        file(r, "elsewhere/real/x.js", "x");
        file(r, "linked/package.json", "{}");
        symlink(r.join("elsewhere/real"), r.join("linked/node_modules")).unwrap();
        let v = search(r);
        assert_eq!(names(r, &v), ["infra/.terraform", "py/.venv", "py2/venv", "rust/target", "web/node_modules"]);
        assert_eq!(v.iter().map(|f| f.no_recipe).collect::<Vec<_>>(), [false, true, false, false, false]);
        assert!(v.iter().all(|f| f.keep.is_none() && f.used > 0));
        assert!(v[4].size > 0);
    }

    #[test]
    fn keeps_state_tracked_files_and_folders_in_use() {
        let t = temp("keep");
        let r = &t.0;
        file(r, "a/.terragrunt-cache/x/y/terraform.tfstate", r#"{"resources":[{"type":"aws_vpc"}]}"#);
        file(r, "b/.terragrunt-cache/x/y/terraform.tfstate", r#"{"resources":[]}"#);
        file(r, "c/.terragrunt-cache/x/y/.terraform/terraform.tfstate", r#"{"backend":{}}"#);
        file(r, "b/.terragrunt-cache/x/z/terraform.tfstate", "");
        file(r, "d/package.json", "{}");
        file(r, "d/node_modules/a.js", "x");
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(r.join("d")).args(args).output().unwrap().status.success());
        git(&["init", "-q"]);
        git(&["add", "-f", "node_modules"]);
        file(r, "e/package.json", "{}");
        file(r, "e/node_modules/a.js", "x");
        let mut child = Command::new("sleep").arg("30").current_dir(r.join("e/node_modules")).spawn().unwrap();
        let v = search(r);
        let keeps: Vec<_> = v.iter().map(|f| f.keep).collect();
        let refused = remove(&Found { keep: None, ..v[4].clone() }, &Developer::default());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(keeps, [Some(Keep::State), None, None, Some(Keep::Tracked), Some(Keep::InUse)]);
        assert!(refused.is_err(), "checked again when removing");
        assert!(r.join("e/node_modules/a.js").exists());
    }

    #[test]
    fn removes_the_folder_and_nothing_behind_links() {
        let t = temp("remove");
        let r = &t.0;
        file(r, "outside/keep.txt", "x");
        file(r, "web/package.json", "{}");
        file(r, "web/node_modules/a/i.js", "x");
        symlink(r.join("outside"), r.join("web/node_modules/link")).unwrap();
        file(r, "infra/main.tf", "");
        file(r, "infra/terraform.tfstate", "{}");
        file(r, "infra/.terraform/providers/aws", "x");
        file(r, "infra/.terraform/environment", "production");
        let c = Developer::default();
        let v = search(r);
        for f in &v {
            remove(f, &c).unwrap();
        }
        assert!(!r.join("web/node_modules").exists() && r.join("web/package.json").exists());
        assert!(r.join("outside/keep.txt").exists(), "the target of a link stays");
        assert!(!r.join("infra/.terraform/providers").exists() && r.join("infra/terraform.tfstate").exists());
        assert_eq!(read_to_string(r.join("infra/.terraform/environment")).unwrap(), "production");
        assert!(remove(&v[1], &c).is_err(), "already gone");
        // Replaced by a link since the search.
        file(r, "x/package.json", "{}");
        symlink(r.join("outside"), r.join("x/node_modules")).unwrap();
        let f = Found { path: r.join("x/node_modules"), ..v[1].clone() };
        assert!(remove(&f, &c).is_err());
        assert!(r.join("outside/keep.txt").exists());
    }

    #[test]
    fn measures_folders_and_files() {
        let t = temp("usage");
        let r = &t.0;
        create_dir_all(r.join("big/deep")).unwrap();
        create_dir_all(r.join("small")).unwrap();
        write(r.join("big/deep/film.bin"), vec![1u8; 8 << 20]).unwrap();
        std::fs::hard_link(r.join("big/deep/film.bin"), r.join("small/same.bin")).unwrap();
        let u = Usage::measure(r, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(u.files.len(), 1, "a second name is not a second file");
        assert!((8 << 20..9 << 20).contains(&u.size(r)));
        assert_eq!(u.children(r).len(), 1);
        assert!(u.children(&u.children(r)[0].0).len() <= 1);
    }

    #[test]
    fn reads_the_answer_of_the_administrator() {
        let text = b"30\t/var/lib\x0040\t/var\x00100\t/\x00700\t/media/a\x00\x001:7 4\t/var/big\x001:7 4\t/var/same\x001:8 9\t/x\ny\x00";
        let (disks, go) = ([PathBuf::from("/"), "/media/a".into()], AtomicBool::new(false));
        let u = Usage::read(&text[..], &disks, &go, &mut |_| {}).unwrap();
        assert_eq!(u.size(Path::new("/")), 800, "with the second disk");
        assert_eq!(u.children(Path::new("/")), [("/media".into(), 700), ("/var".into(), 40)]);
        assert_eq!(u.files, [("/x\ny".into(), 9 * 512), ("/var/big".into(), 4 * 512)]);
        assert!(Usage::read(&b""[..], &disks, &go, &mut |_| {}).is_none(), "no password");
    }

    #[test]
    fn searches_real_disks_once() {
        let m = parse_mounts("/dev/a / ext4 rw,relatime 0 0\n/dev/a /again ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/loop1 /snap/x squashfs ro 0 0\n/dev/b /media/My\\040Disk exfat rw 0 0\nserver:/x /net nfs rw 0 0\n/dev/c /old ext4 ro 0 0\n");
        assert_eq!(m, [PathBuf::from("/"), "/media/My Disk".into()]);
    }
}
