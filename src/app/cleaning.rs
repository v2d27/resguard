//! "Clean up" on the page "Free disk space": the user chooses, sees how much it frees, and confirms once.

use super::{App, first_line, post, update_model};
use crate::cleaning::{self, TASKS, Task};
use crate::config::{CleanAction, Cleanup};
use crate::events::What;
use crate::i18n::{tr, trf};
use crate::memory::Watch;
use crate::sample::size;
use crate::{Api, CleanView, Dashboard, Live, finder, hardware, system, units};
use slint::ComponentHandle;

#[derive(Clone)]
enum Job {
    Own(CleanAction),
    Admin(&'static Task),
}

#[derive(Clone, Copy, PartialEq)]
enum Bytes {
    Measuring,
    /// Nobody can tell before.
    Unknown,
    Known(u64),
}

#[derive(Clone)]
struct Row {
    job: Job,
    bytes: Bytes,
    chosen: bool,
    busy: bool,
    /// How it went.
    state: String,
}

/// Less is not worth a row.
const SMALLEST: u64 = 1 << 20;

impl Row {
    fn new(job: Job) -> Self {
        Self { job, bytes: Bytes::Measuring, chosen: false, busy: false, state: String::new() }
    }

    fn name(&self) -> &str {
        match &self.job {
            Job::Own(a) => &a.name,
            Job::Admin(t) => t.name,
        }
    }

    fn known(&self) -> u64 {
        if let Bytes::Known(b) = self.bytes { b } else { 0 }
    }

    fn is_empty(&self) -> bool {
        matches!(self.bytes, Bytes::Known(b) if b < SMALLEST)
    }

    fn measure(&self, c: &Cleanup) -> Bytes {
        match &self.job {
            Job::Own(a) => cleaning::own_bytes(a).map_or(Bytes::Unknown, Bytes::Known),
            Job::Admin(t) => Bytes::Known(t.bytes(c)),
        }
    }
}

#[derive(Default)]
pub struct Cleaning {
    rows: Vec<Row>,
    /// 0 ready, 1 measuring, 2 cleaning
    state: i32,
    disk: String,
    /// Space that only comes back when a program ends.
    held: String,
}

impl Cleaning {
    pub fn clear(&mut self) {
        // A running one reports to its rows.
        if self.state == 0 {
            self.rows.clear();
        }
    }

    fn row(&mut self, name: &str) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.name() == name)
    }

    /// Own files first, then what needs the administrator; the biggest first.
    fn sort(&mut self) {
        self.rows.sort_by_key(|r| (matches!(r.job, Job::Admin(_)), std::cmp::Reverse(r.known())));
    }
}

fn disk_text() -> String {
    let Some(v) = hardware::volumes().into_iter().find(|v| v.path == "/") else { return String::new() };
    let mut t = trf("{} of {} used, {} free.", &[&size(v.used), &size(v.size), &size(v.size - v.used)]);
    if v.inodes >= 70.0 {
        t += &format!(" {}", trf("{} of the possible number of files is used.", &[&format!("{:.0}%", v.inodes)]));
    }
    t
}

fn held_text() -> String {
    let list = hardware::deleted_but_open();
    let total: u64 = list.iter().map(|f| f.2).sum();
    if total < 500 << 20 {
        return String::new();
    }
    let mut names: Vec<String> = vec![];
    for (pid, ..) in &list {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string();
        if !name.is_empty() && !names.contains(&name) && names.len() < 3 {
            names.push(name);
        }
    }
    trf("{} of removed files are still held by running programs. Restart them to free it: {}", &[&size(total as f64), &names.join(", ")])
}

impl App {
    pub(super) fn measure_cleanup(&mut self) {
        if self.cleaning.state != 0 {
            return self.show_cleanup();
        }
        let c = self.config.cleanup.clone();
        let old = std::mem::take(&mut self.cleaning.rows);
        let jobs = c.actions.iter().cloned().map(Job::Own).chain(TASKS.iter().map(Job::Admin));
        self.cleaning.rows = jobs.map(Row::new).collect();
        for r in &mut self.cleaning.rows {
            r.chosen = old.iter().any(|o| o.name() == r.name() && o.chosen);
        }
        self.cleaning.state = 1;
        self.show_cleanup();
        let rows = self.cleaning.rows.clone();
        std::thread::spawn(move || {
            finder::work_in_background();
            let _small = Watch::start();
            let (disk, held) = (disk_text(), held_text());
            post(move |a| {
                (a.cleaning.disk, a.cleaning.held) = (disk, held);
                a.show_cleanup();
            });
            for r in rows {
                let bytes = r.measure(&c);
                post(move |a| {
                    if let Some(x) = a.cleaning.row(r.name()) {
                        x.bytes = bytes;
                        x.chosen &= !x.is_empty();
                    }
                    a.show_cleanup();
                });
            }
            post(|a| {
                a.cleaning.state = 0;
                a.cleaning.sort();
                a.show_cleanup();
            });
        });
    }

    pub(super) fn show_cleanup(&self) {
        let Some(w) = &self.window else { return };
        let (live, c) = (w.global::<Live>(), &self.cleaning);
        let (mut views, mut group) = (vec![], None);
        for (i, r) in c.rows.iter().enumerate() {
            if r.is_empty() && r.state.is_empty() {
                continue;
            }
            let (help, admin) = match &r.job {
                Job::Own(a) => (tr(&a.help), false),
                Job::Admin(t) if t.key == "journal" => (tr(t.help).replace("200", &self.config.cleanup.keep_log_mb.to_string()), true),
                Job::Admin(t) => (tr(t.help), true),
            };
            views.push(CleanView {
                id: i as i32,
                heading: match admin {
                    _ if group == Some(admin) => String::new(),
                    true => tr("With the administrator password"),
                    false => tr("Without a password"),
                }
                .into(),
                name: tr(r.name()).into(),
                help: help.into(),
                size: match r.bytes {
                    Bytes::Measuring => "…".into(),
                    Bytes::Unknown => tr("Unknown"),
                    Bytes::Known(b) if b < SMALLEST => tr("Empty"),
                    Bytes::Known(b) => size(b as f64),
                }
                .into(),
                state: r.state.as_str().into(),
                busy: r.busy,
                chosen: r.chosen,
                enabled: c.state != 2 && !r.is_empty(),
            });
            group = Some(admin);
        }
        update_model(&w.get_cleanup(), views, |m| w.set_cleanup(m));
        let total: u64 = c.rows.iter().map(Row::known).sum();
        let found = if c.state == 1 { tr("Measuring…") } else { trf("About {} can be cleaned.", &[&size(total as f64)]) };
        live.set_clean_disk(format!("{} {found}", c.disk).trim().into());
        live.set_clean_held(c.held.as_str().into());
        live.set_clean_state(c.state);
        let chosen: Vec<&Row> = c.rows.iter().filter(|r| r.chosen).collect();
        let bytes: u64 = chosen.iter().map(|r| r.known()).sum();
        let text = trf("{} chosen, frees about {}", &[&chosen.len().to_string(), &size(bytes as f64)]);
        live.set_clean_chosen(if chosen.is_empty() { String::new() } else { text }.into());
    }

    fn clean_chosen(&mut self) {
        if self.cleaning.state != 0 {
            return;
        }
        let c = self.config.cleanup.clone();
        let mut chosen: Vec<Row> = vec![];
        for r in self.cleaning.rows.iter_mut().filter(|r| r.chosen) {
            r.state.clear();
            r.busy = true;
            chosen.push(r.clone());
        }
        if chosen.is_empty() {
            return;
        }
        self.cleaning.state = 2;
        self.show_cleanup();
        std::thread::spawn(move || {
            let _small = Watch::start();
            let tasks: Vec<&Task> = chosen.iter().filter_map(|r| if let Job::Admin(t) = r.job { Some(t) } else { None }).collect();
            // First, while somebody is there to type the password.
            let answer = if tasks.is_empty() { Ok(String::new()) } else { system::ask_admin(&cleaning::admin_script(&tasks, &c)) };
            finder::work_in_background();
            chosen.sort_by_key(|r| matches!(r.job, Job::Own(_)));
            let (mut freed, mut done, mut failed) = (0, vec![], vec![]);
            for r in chosen {
                let result = match &r.job {
                    Job::Own(a) => units::run("sh", &["-c", &a.command]).map(drop),
                    Job::Admin(t) => answer.as_ref().map_err(String::clone).and_then(|text| cleaning::result(text, t.key)),
                };
                let bytes = r.measure(&c);
                if let (Bytes::Known(old), Bytes::Known(new)) = (r.bytes, bytes) {
                    freed += old.saturating_sub(new);
                }
                let state = match result {
                    Ok(()) => {
                        done.push(tr(r.name()));
                        tr("Done.")
                    }
                    Err(e) => {
                        failed.push(format!("{}: {}", tr(r.name()), first_line(&e)));
                        trf("Did not work: {}", &[first_line(&e)])
                    }
                };
                post(move |a| {
                    if let Some(x) = a.cleaning.row(r.name()) {
                        (x.bytes, x.state, x.busy, x.chosen) = (bytes, state, false, false);
                    }
                    a.show_cleanup();
                });
            }
            let disk = disk_text();
            post(move |a| {
                a.cleaning.state = 0;
                a.cleaning.disk = disk;
                if !done.is_empty() {
                    let text = trf("About {} freed.", &[&size(freed as f64)]);
                    a.events.add(What::Action, format!("{} {}", text, done.join(", ")));
                    a.say(&text, false);
                }
                if let Some(first) = failed.first().cloned() {
                    failed.into_iter().for_each(|f| a.events.add(What::Failed, f));
                    a.say(&trf("Not removed: {}", &[&first]), true);
                }
                a.show_cleanup();
            });
        });
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_clean_choose(|i, on| post(move |a| {
        if let Some(r) = a.cleaning.rows.get_mut(i as usize).filter(|r| !r.busy) {
            r.chosen = on;
        }
        a.show_cleanup();
    }));
    api.on_clean_run(|| post(App::clean_chosen));
}
