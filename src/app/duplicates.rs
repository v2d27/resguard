//! Files with the same content on the page "Disk cleanup". One of each always stays.

use super::disk_page::{reporter, short};
use super::{App, post, update_model};
use crate::act::Act;
use crate::duplicates::{self, Group};
use crate::history::date;
use crate::i18n::{tr, trf};
use crate::memory::Watch;
use crate::sample::size;
use crate::{Api, Dashboard, DuplicateRow, Live, finder};
use slint::ComponentHandle;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct Duplicates {
    groups: Vec<Group>,
    chosen: HashSet<PathBuf>,
    /// 0 nothing yet, 1 searching, 2 done
    state: i32,
    stop: Arc<AtomicBool>,
}

impl Duplicates {
    /// Chooses all but the oldest one of every group.
    fn choose_copies(&mut self) {
        self.chosen = self.groups.iter().flat_map(|g| g.files.iter().skip(1).map(|f| f.0.clone())).collect();
    }

    /// `false` when it would be the last one of its group.
    fn choose(&mut self, group: usize, file: usize, on: bool) -> bool {
        let Some(g) = self.groups.get(group) else { return true };
        let Some((path, _)) = g.files.get(file) else { return true };
        if !on {
            self.chosen.remove(path);
            return true;
        }
        if g.files.iter().filter(|f| f.0 != *path).all(|f| self.chosen.contains(&f.0)) {
            return false;
        }
        self.chosen.insert(path.clone())
    }

    /// Every chosen file with one of its group that stays.
    fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        self.groups.iter().filter_map(|g| Some((g, &g.files.iter().find(|f| !self.chosen.contains(&f.0))?.0))).flat_map(|(g, stays)| {
            g.files.iter().filter(|f| self.chosen.contains(&f.0)).map(move |f| (f.0.clone(), stays.clone()))
        }).collect()
    }

    fn forget(&mut self, gone: impl Fn(&PathBuf) -> bool) {
        for g in &mut self.groups {
            g.files.retain(|f| !gone(&f.0));
        }
        self.groups.retain(|g| g.files.len() > 1);
        self.chosen.retain(|f| !gone(f));
    }
}

impl App {
    fn find_duplicates(&mut self) {
        if self.duplicates.state == 1 {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.duplicates = Duplicates { state: 1, stop: stop.clone(), ..Duplicates::default() };
        self.show_duplicates();
        let c = self.config.developer.clone();
        std::thread::spawn(move || {
            finder::work_in_background();
            let _small = Watch::start();
            let groups = duplicates::find(&crate::config::home(), &c, &stop, reporter(|l, t| l.set_duplicates_now(t.into())));
            let stopped = stop.load(Ordering::Relaxed);
            post(move |a| {
                a.duplicates.groups = groups;
                a.duplicates.state = if stopped { 0 } else { 2 };
                a.show_duplicates();
            });
        });
    }

    pub(super) fn show_duplicates(&self) {
        let Some(w) = &self.window else { return };
        let (live, d) = (w.global::<Live>(), &self.duplicates);
        let mut rows = vec![];
        for (i, g) in d.groups.iter().enumerate() {
            let name = g.files[0].0.file_name().unwrap_or_default().to_string_lossy().into_owned();
            rows.push(DuplicateRow {
                group: i as i32, file: -1, name: name.into(),
                detail: trf("{} equal files, {} each", &[&g.files.len().to_string(), &size(g.size as f64)]).into(),
                size: size(g.extra() as f64).into(), chosen: false,
            });
            rows.extend(g.files.iter().take(30).enumerate().map(|(k, (path, time))| DuplicateRow {
                group: i as i32, file: k as i32, name: short(path).into(),
                detail: trf("Changed {}", &[&date(*time)]).into(), size: "".into(), chosen: d.chosen.contains(path),
            }));
        }
        update_model(&live.get_duplicates(), rows, |m| live.set_duplicates(m));
        let extra: u64 = d.groups.iter().map(Group::extra).sum();
        live.set_duplicates_total(if d.groups.is_empty() { tr("No equal files over 1 MB found.") } else { trf("{} are used more than once.", &[&size(extra as f64)]) }.into());
        let bytes: u64 = d.groups.iter().map(|g| g.size * g.files.iter().filter(|f| d.chosen.contains(&f.0)).count() as u64).sum();
        let text = trf("{} chosen, frees about {}", &[&d.chosen.len().to_string(), &size(bytes as f64)]);
        live.set_duplicates_chosen(if d.chosen.is_empty() { String::new() } else { text }.into());
        live.set_duplicates_state(d.state);
    }

    pub(super) fn forget_duplicates(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let moved: HashSet<&PathBuf> = moved.iter().map(|m| &m.0).collect();
        // What could not be moved is still there.
        self.duplicates.forget(|f| moved.contains(f) && !f.exists());
        self.show_duplicates();
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_duplicates_find(|| post(App::find_duplicates));
    api.on_duplicates_stop(|| post(|a| a.duplicates.stop.store(true, Ordering::Relaxed)));
    api.on_duplicates_choose(|g, f, on| post(move |a| {
        if !a.duplicates.choose(g.max(0) as usize, f.max(0) as usize, on) {
            a.say(&tr("One of the equal files has to stay."), true);
        }
        a.show_duplicates();
    }));
    api.on_duplicates_copies(|on| post(move |a| {
        if on { a.duplicates.choose_copies() } else { a.duplicates.chosen.clear() }
        a.show_duplicates();
    }));
    api.on_duplicates_remove(|| post(|a| {
        let files = a.duplicates.pairs();
        if !files.is_empty() {
            a.propose(Act::Trash { files });
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_always_stays() {
        let f = |n: &str| (PathBuf::from(n), 0);
        let mut d = Duplicates { groups: vec![Group { size: 5, files: vec![f("/a"), f("/b"), f("/c")] }, Group { size: 5, files: vec![f("/x"), f("/y")] }], ..Default::default() };
        d.choose_copies();
        assert_eq!(d.pairs(), [("/b".into(), "/a".into()), ("/c".into(), "/a".into()), ("/y".into(), "/x".into())]);
        assert!(!d.choose(0, 0, true), "the last one of a group");
        assert!(d.choose(0, 1, false) && d.choose(0, 0, true));
        assert_eq!(d.pairs()[..2], [("/a".into(), "/b".into()), ("/c".into(), "/b".into())]);
        d.forget(|p| p == &PathBuf::from("/y"));
        assert_eq!((d.groups.len(), d.pairs().len()), (1, 2));
    }
}
