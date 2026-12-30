//! Developer folders and the largest files on the page "Disk cleanup".

use super::{App, first_line, model, post, update_model};
use crate::events::What;
use crate::finder::{self, Found, Keep, Usage};
use crate::history::now;
use crate::i18n::{tr, trf};
use crate::memory::Watch;
use crate::sample::size;
use crate::{Api, Dashboard, FolderRow, Live, UsageRow, units};
use slint::ComponentHandle;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Choices of the page in days.
const AGES: [i64; 4] = [0, 30, 90, 365];

#[derive(Default)]
pub struct Disk {
    pub(super) found: Vec<Found>,
    chosen: HashSet<PathBuf>,
    open: HashSet<usize>,
    age: usize,
    /// 0 nothing yet, 1 searching, 2 done, 3 removing
    pub(super) state: i32,
    stopped: bool,
    pub(super) stop: Arc<AtomicBool>,
    usage: Option<Usage>,
    usage_stop: Arc<AtomicBool>,
    folder: PathBuf,
}

impl Disk {
    /// The folders can be read again from the last scan, the largest files cannot.
    pub(super) fn forget_folders(&mut self) {
        let old = std::mem::take(self);
        *self = Disk { usage: old.usage, usage_stop: old.usage_stop, folder: old.folder, ..Disk::default() };
    }
}

pub(super) fn short(p: &Path) -> String {
    match p.strip_prefix(crate::config::home()) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Sends the current folder to the window, but not more often than somebody can read.
pub(super) fn reporter(show: fn(&Live<'_>, String)) -> impl FnMut(&Path) {
    let mut last = Instant::now() - Duration::from_secs(1);
    move |p| {
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            let text = short(p);
            post(move |a| {
                if let Some(w) = &a.window {
                    show(&w.global::<Live>(), text);
                }
            });
        }
    }
}

impl App {
    fn days(f: &Found) -> i64 {
        (now() - f.used).max(0) / 86400
    }

    /// Folders that fit the chosen age, with their position.
    fn folders(&self) -> impl Iterator<Item = (usize, &Found)> {
        let age = AGES[self.disk.age];
        self.disk.found.iter().enumerate().filter(move |(_, f)| Self::days(f) >= age)
    }

    pub(super) fn show_folders(&self) {
        let Some(w) = &self.window else { return };
        let (live, d) = (w.global::<Live>(), &self.disk);
        let mut rows = vec![];
        for (k, kind) in self.config.developer.kinds.iter().enumerate() {
            let mut list: Vec<_> = self.folders().filter(|(_, f)| f.kind == k).collect();
            if list.is_empty() {
                continue;
            }
            list.sort_by_key(|(_, f)| std::cmp::Reverse(f.size));
            let chosen = list.iter().filter(|(_, f)| d.chosen.contains(&f.path)).count();
            let easy = list.iter().filter(|(_, f)| f.keep.is_none() && !f.no_recipe).count();
            let total: u64 = list.iter().map(|(_, f)| f.size).sum();
            rows.push(FolderRow {
                header: true,
                kind: k as i32,
                item: -1,
                name: tr(&kind.name).into(),
                detail: format!("{}  {}", trf("{} folders.", &[&list.len().to_string()]), tr(&kind.help)).into(),
                size: size(total as f64).into(),
                chosen: if chosen == 0 { 0 } else if chosen >= easy { 2 } else { 1 },
                locked: list.iter().all(|(_, f)| f.keep.is_some()),
                open: d.open.contains(&k),
            });
            if d.open.contains(&k) {
                rows.extend(list.into_iter().map(|(i, f)| FolderRow {
                    header: false,
                    kind: k as i32,
                    item: i as i32,
                    name: short(&f.path).into(),
                    detail: self.about(f).into(),
                    size: size(f.size as f64).into(),
                    chosen: if d.chosen.contains(&f.path) { 2 } else { 0 },
                    locked: f.keep.is_some(),
                    open: false,
                }));
            }
        }
        update_model(&live.get_folders(), rows, |m| live.set_folders(m));
        let sum = |it: &mut dyn Iterator<Item = &Found>| it.fold((0, 0u64), |(n, s), f| (n + 1, s + f.size));
        let (n, bytes) = sum(&mut self.folders().map(|(_, f)| f));
        let mut total = if n == 0 { tr("Nothing found.") } else { trf("{} folders with {} found.", &[&n.to_string(), &size(bytes as f64)]) };
        if d.stopped {
            total += &format!(" {}", tr("The search was stopped early."));
        }
        live.set_folders_total(total.into());
        let (n, bytes) = sum(&mut d.found.iter().filter(|f| d.chosen.contains(&f.path)));
        live.set_folders_chosen(if n == 0 { String::new() } else { trf("{} chosen, frees about {}", &[&n.to_string(), &size(bytes as f64)]) }.into());
        live.set_folders_state(d.state);
        live.set_folders_age(d.age as i32);
    }

    fn about(&self, f: &Found) -> String {
        match f.keep {
            Some(Keep::InUse) => return tr("In use by a program now."),
            Some(Keep::Tracked) => return tr("Part of a git project, so it is kept."),
            Some(Keep::State) => return tr("Holds a Terraform state that would be lost, so it is kept."),
            None => {}
        }
        let mut t = match Self::days(f) {
            0 => tr("Project changed today."),
            d => trf("Project last changed {} days ago.", &[&d.to_string()]),
        };
        if f.no_recipe {
            t += &format!(" {}", tr("No list of packages beside it: you must know yourself what to install again."));
        }
        t
    }

    pub(super) fn find_folders(&mut self) {
        if matches!(self.disk.state, 1 | 3) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.disk = Disk { state: 1, stop: stop.clone(), age: self.disk.age, usage: self.disk.usage.take(), usage_stop: self.disk.usage_stop.clone(), folder: self.disk.folder.clone(), ..Disk::default() };
        self.show_folders();
        let c = self.config.developer.clone();
        std::thread::spawn(move || {
            finder::work_in_background();
            let _small = Watch::start();
            let now = reporter(|l, t| l.set_folders_now(t.into()));
            finder::find(&c, &finder::disks(), &crate::config::home(), &stop, now, |f| {
                post(move |a| {
                    a.disk.found.push(f);
                    a.show_folders();
                });
            });
            let stopped = stop.load(Ordering::Relaxed);
            post(move |a| {
                a.disk.state = 2;
                a.disk.stopped = stopped;
                a.show_folders();
                if !stopped {
                    a.save_scan();
                }
            });
        });
    }

    fn choose_folder(&mut self, kind: i32, item: i32, on: bool) {
        let paths: Vec<PathBuf> = self
            .folders()
            .filter(|(i, f)| f.keep.is_none() && if item >= 0 {
                *i == item as usize
            } else {
                // The whole kind: folders that nobody could make again must be chosen one by one.
                f.kind == kind as usize && !(on && f.no_recipe)
            })
            .map(|(_, f)| f.path.clone())
            .collect();
        for p in paths {
            if on { self.disk.chosen.insert(p) } else { self.disk.chosen.remove(&p) };
        }
        self.show_folders();
    }

    fn remove_folders(&mut self) {
        if self.disk.state != 2 || self.disk.chosen.is_empty() {
            return;
        }
        self.disk.state = 3;
        self.show_folders();
        let list: Vec<Found> = self.disk.found.iter().filter(|f| self.disk.chosen.contains(&f.path)).cloned().collect();
        let c = self.config.developer.clone();
        std::thread::spawn(move || {
            finder::work_in_background();
            let _small = Watch::start();
            let (mut n, mut freed, mut problem) = (0, 0, None);
            for f in list {
                match finder::remove(&f, &c) {
                    Ok(()) => {
                        (n, freed) = (n + 1, freed + f.size);
                        post(move |a| {
                            a.disk.found.retain(|x| x.path != f.path);
                            a.disk.chosen.remove(&f.path);
                            a.show_folders();
                        });
                    }
                    Err(e) => problem = Some(format!("{}: {}", short(&f.path), first_line(&e))),
                }
            }
            post(move |a| {
                a.disk.state = 2;
                if n > 0 {
                    let text = trf("{} folders removed, {} freed.", &[&n.to_string(), &size(freed as f64)]);
                    a.events.add(What::Action, text.clone());
                    a.say(&text, false);
                }
                if let Some(p) = problem {
                    a.events.add(What::Failed, p.clone());
                    a.say(&trf("Not removed: {}", &[&p]), true);
                }
                a.show_folders();
                a.save_scan();
            });
        });
    }

    // ---- largest files ----

    fn measure_usage(&mut self, whole_disk: bool) {
        let Some(w) = &self.window else { return };
        w.global::<Live>().set_usage_state(1);
        w.global::<Live>().set_usage_now(if whole_disk { tr("Waiting for the password…") } else { String::new() }.into());
        let stop = Arc::new(AtomicBool::new(false));
        self.disk.usage_stop = stop.clone();
        let root = if whole_disk { "/".into() } else { crate::config::home() };
        std::thread::spawn(move || {
            finder::work_in_background();
            let _small = Watch::start();
            let mut now = reporter(|l, t| l.set_usage_now(t.into()));
            let all = if whole_disk { Usage::measure_as_admin(&finder::disks(), &stop, &mut now) } else { None };
            let u = all.unwrap_or_else(|| Usage::measure(&root, &stop, &mut now));
            post(move |a| {
                a.disk.folder = u.root.clone();
                a.disk.usage = Some(u);
                if let Some(w) = &a.window {
                    w.global::<Live>().set_usage_state(2);
                }
                a.show_usage();
            });
        });
    }

    pub(super) fn show_usage(&self) {
        let (Some(w), Some(u)) = (&self.window, &self.disk.usage) else { return };
        let live = w.global::<Live>();
        let row = |p: &Path, name: String, bytes: u64, most: u64, folder| UsageRow {
            name: name.into(), path: p.display().to_string().into(), size: size(bytes as f64).into(),
            share: bytes as f32 / most.max(1) as f32 * 100.0, folder, note: match what_is(p) {
                // The name says more than the start of a long path.
                t if t.is_empty() && !folder => p.parent().map(short).unwrap_or_default(),
                t => t,
            }.into(),
        };
        let folders = u.children(&self.disk.folder);
        let most = folders.first().map_or(1, |f| f.1);
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        live.set_usage_folders(model(folders.iter().map(|(p, s)| row(p, name(p), *s, most, true)).collect()));
        let most = u.files.first().map_or(1, |f| f.1);
        live.set_usage_files(model(u.files.iter().map(|(p, s)| row(p, name(p), *s, most, false)).collect()));
        live.set_usage_path(short(&self.disk.folder).into());
        live.set_usage_total(size(u.size(&self.disk.folder) as f64).into());
        live.set_usage_up(self.disk.folder != u.root);
        live.set_usage_locked(u.locked);
        live.set_usage_state(2);
    }

    fn enter_folder(&mut self, path: &str) {
        let Some(u) = &self.disk.usage else { return };
        let new = if path == ".." { self.disk.folder.parent().map(Path::to_path_buf) } else { Some(path.into()) };
        if let Some(p) = new.filter(|p| p.starts_with(&u.root)) {
            self.disk.folder = p;
            self.show_usage();
        }
    }
}

/// Folders that everybody meets when the disk is full, and what to do about them.
fn what_is(p: &Path) -> String {
    if let Ok(rest) = p.strip_prefix(crate::config::home()) {
        return match rest.to_str() {
            Some(".cache") => tr("Programs fill it again when needed. See Clean up."),
            Some(".local/share") => tr("Data of your programs, and the trash."),
            Some("snap") => tr("Settings and data of apps from the Ubuntu store."),
            _ => String::new(),
        };
    }
    match p.to_str() {
        Some("/home") => tr("Files of all users."),
        Some("/tmp" | "/var/tmp") => tr("Temporary files. See Clean up."),
        Some("/var/log") => tr("Log files. See Clean up."),
        Some("/var/log/journal") => tr("The system log. See Clean up."),
        Some("/var/cache") => tr("Data that is loaded again when needed."),
        Some("/var/cache/apt") => tr("Package downloads. See Clean up."),
        Some("/var/lib/docker" | "/var/lib/containerd") => tr("Docker images, containers and volumes. See Clean up, never delete files here."),
        Some("/var/lib/snapd") => tr("Apps from the Ubuntu store. Clean up removes their old versions."),
        Some("/var/lib") => tr("Data of installed programs. Do not delete anything here by hand."),
        Some("/usr") => tr("Ubuntu and installed programs. Do not delete anything here by hand."),
        Some("/boot") => tr("Needed to start the computer. Do not delete anything here by hand."),
        Some("/opt") => tr("Programs that were installed beside Ubuntu."),
        Some("/swap.img" | "/swapfile") => tr("Memory on the disk (swap). Ubuntu needs it."),
        Some("/root") => tr("Files of the administrator."),
        _ => String::new(),
    }
}

/// `file:///home/a%20b`
fn address(path: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"/-._~".contains(&b);
    path.bytes().fold("file://".to_string(), |s, b| if safe(b) { s + &(b as char).to_string() } else { format!("{s}%{b:02X}") })
}

fn show_in_files(path: &str) {
    let uri = address(path);
    std::thread::spawn(move || {
        const NAME: &str = "org.freedesktop.FileManager1";
        let args = ["--user", "--timeout=10", "call", NAME, "/org/freedesktop/FileManager1", NAME, "ShowItems", "ass", "1", &uri, ""];
        if let Err(e) = units::run("busctl", &args) {
            post(move |a| a.say(first_line(&e), true));
        }
    });
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_folders_find(|| post(App::find_folders));
    api.on_folders_stop(|| post(|a| a.disk.stop.store(true, Ordering::Relaxed)));
    api.on_folders_open(|k| post(move |a| {
        if !a.disk.open.remove(&(k as usize)) {
            a.disk.open.insert(k as usize);
        }
        a.show_folders();
    }));
    api.on_folders_choose(|kind, item, on| post(move |a| a.choose_folder(kind, item, on)));
    api.on_folders_age(|i| post(move |a| {
        a.disk.age = (i.max(0) as usize).min(AGES.len() - 1);
        // Hidden folders must not be removed by surprise.
        let shown: HashSet<PathBuf> = a.folders().map(|(_, f)| f.path.clone()).collect();
        a.disk.chosen.retain(|p| shown.contains(p));
        a.show_folders();
    }));
    api.on_folders_remove(|| post(App::remove_folders));
    api.on_usage_measure(|place| post(move |a| a.measure_usage(place == 1)));
    api.on_usage_stop(|| post(|a| a.disk.usage_stop.store(true, Ordering::Relaxed)));
    api.on_usage_enter(|p| post(move |a| a.enter_folder(&p)));
    api.on_usage_show(|p| show_in_files(&p));
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_addresses_are_escaped() {
        assert_eq!(super::address("/home/a b/ô#.txt"), "file:///home/a%20b/%C3%B4%23.txt");
    }
}
