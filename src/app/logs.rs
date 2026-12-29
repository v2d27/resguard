//! The Logs page.

use super::{App, first_line, model, post};
use crate::history::{clock, date, date_and_clock, local};
use crate::i18n::{tr, trf};
use crate::logs::{self, Entry, Filter, HOURS};
use crate::{Api, Dashboard, Live, LogView};
use slint::ComponentHandle;
use std::fmt::Write;

/// More rows only make the window slow; the filters find the rest.
const ROWS: usize = 1000;

pub struct Logs {
    list: Vec<Entry>,
    hours: usize,
    filter: Filter,
    loading: bool,
    loaded: bool,
    locked: bool,
    live: bool,
    repeated: bool,
}

impl Default for Logs {
    fn default() -> Self {
        let filter = Filter { severity: 1, ..Filter::default() };
        Self { list: vec![], hours: 0, filter, loading: false, loaded: false, locked: false, live: false, repeated: false }
    }
}

impl App {
    pub(super) fn open_logs(&mut self) {
        if !self.logs.loaded {
            self.load_logs(false);
        }
        self.show_logs();
    }

    fn load_logs(&mut self, as_admin: bool) {
        if self.logs.loading {
            return;
        }
        self.logs.loading = true;
        let hours = self.logs.hours;
        std::thread::spawn(move || {
            let r = logs::read(HOURS[hours], None, as_admin);
            // Without the rights the log of the computer is missing even when some own lines were found.
            let locked = !as_admin && !logs::may_read();
            post(move |a| {
                a.logs.loading = false;
                match r {
                    Ok(list) => {
                        a.logs.list = list.unwrap_or_default();
                        a.logs.locked = locked;
                        a.logs.loaded = true;
                    }
                    Err(e) if as_admin && (e.contains("dismissed") || e.contains("Not authorized")) => {
                        a.say(&tr("Not read: administrator permission was not given."), true);
                    }
                    Err(e) => a.say(first_line(&e), true),
                }
                if a.logs.hours != hours {
                    a.load_logs(false);
                }
                a.show_logs();
            });
        });
        self.show_logs();
    }

    /// New lines while "Follow" is on.
    pub(super) fn follow_logs(&mut self) {
        if !self.logs.live || self.logs.loading {
            return;
        }
        self.logs.loading = true;
        let newest = self.logs.list.first().map_or(0, |e| e.time);
        std::thread::spawn(move || {
            let new = logs::newer(newest);
            post(move |a| {
                a.logs.loading = false;
                if let Ok(mut new) = new.map(|n| n.into_iter().filter(|e| e.time > newest).collect::<Vec<_>>())
                    && !new.is_empty()
                {
                    new.append(&mut a.logs.list);
                    new.truncate(20_000);
                    a.logs.list = new;
                    a.show_logs();
                }
            });
        });
    }

    fn log_view(&self, e: &Entry, count: usize) -> LogView {
        let secs = e.time / 1_000_000;
        let (level, text) = match e.priority {
            0..=2 => (2, tr("Critical")),
            3 => (2, tr("Error")),
            4 => (1, tr("Warning")),
            5 | 6 => (0, tr("Info")),
            _ => (0, tr("Debug")),
        };
        let [_, m, d, ..] = local(secs);
        LogView {
            time: format!("{m:02}-{d:02} {}:{:02}", clock(secs), local(secs)[5]).into(),
            level,
            level_text: text.into(),
            source: e.source.as_str().into(),
            message: e.message.as_str().into(),
            count: if count > 1 { format!("{count} ×") } else { String::new() }.into(),
        }
    }

    fn shown_logs(&self) -> Vec<(&Entry, usize)> {
        let fitting = self.logs.list.iter().filter(|e| self.logs.filter.fits(e));
        if self.logs.repeated { logs::repeated(fitting) } else { fitting.map(|e| (e, 1)).collect() }
    }

    fn show_logs(&self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let l = &self.logs;
        let shown = self.shown_logs();
        live.set_logs_count(if shown.len() > ROWS {
            trf("The newest {} of {} entries", &[&ROWS.to_string(), &shown.len().to_string()])
        } else {
            trf("{} entries", &[&shown.len().to_string()])
        }.into());
        live.set_logs(model(shown.into_iter().take(ROWS).map(|(e, n)| self.log_view(e, n)).collect()));
        live.set_logs_loading(l.loading && !l.live);
        live.set_logs_locked(l.locked && l.loaded);
        live.set_logs_live(l.live);
        live.set_logs_repeated(l.repeated);
    }

    fn export_logs(&mut self) {
        let mut text = String::new();
        for (e, n) in self.shown_logs() {
            let count = if n > 1 { format!(" [{n} ×]") } else { String::new() };
            let _ = writeln!(text, "{} <{}> {}{count}: {}", date_and_clock(e.time / 1_000_000), e.priority, e.source, e.message);
        }
        self.export("log", "txt", move |path| std::fs::write(path, text).map_err(|e| e.to_string()));
    }

    /// Writes a file into the folder for downloads and tells where it is.
    pub(super) fn export(&mut self, what: &str, ending: &str, write: impl FnOnce(&std::path::Path) -> Result<(), String> + Send + 'static) {
        let t = crate::history::now();
        let name = format!("resguard-{what}-{}-{}.{ending}", date(t), clock(t).replace(':', ""));
        std::thread::spawn(move || {
            let dir = crate::units::run("xdg-user-dir", &["DOWNLOAD"]).map(|d| d.trim().into()).unwrap_or_else(|_| crate::config::home());
            let path = std::path::PathBuf::from(dir).join(name);
            let r = write(&path);
            post(move |a| match r {
                Ok(()) => a.say(&trf("Saved: {}", &[&path.display().to_string()]), false),
                Err(e) => a.say(&trf("Not saved: {}", &[&e]), true),
            });
        });
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_logs_filter(|hours, severity, source, find| post(move |a| {
        a.logs.filter = Filter { severity, source, find: find.trim().into() };
        let hours = (hours.max(0) as usize).min(HOURS.len() - 1);
        if hours != a.logs.hours {
            a.logs.hours = hours;
            a.load_logs(false);
        }
        a.show_logs();
    }));
    api.on_logs_read(|as_admin| post(move |a| a.load_logs(as_admin)));
    api.on_logs_live(|on| post(move |a| {
        a.logs.live = on;
        a.follow_logs();
        a.show_logs();
    }));
    api.on_logs_repeated(|on| post(move |a| {
        a.logs.repeated = on;
        a.show_logs();
    }));
    api.on_logs_export(|| post(App::export_logs));
}
