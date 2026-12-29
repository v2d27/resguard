//! Settings > About: the version, a look for a newer one, and who makes Resguard.

use super::{App, first_line, post, with};
use crate::history::date_and_clock;
use crate::i18n::{tr, trf};
use crate::{Api, Dashboard, Live, units, update};
use slint::ComponentHandle;

const PROJECT: &str = "https://github.com/v2d27/resguard";
/// Only these can be opened from the page, in the order of its buttons.
const LINKS: [&str; 4] = [
    "https://github.com/v2d27",
    PROJECT,
    "https://github.com/v2d27/resguard/releases",
    "https://github.com/v2d27/resguard/issues",
];

#[derive(Default)]
pub struct About {
    looking: bool,
    /// The last look that somebody asked for had no answer.
    failed: bool,
    pub upgrading: bool,
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_upgrade(|| {
        with(App::upgrade);
    });
    api.on_look_for_update(|| {
        with(|a| a.ask_github(true));
    });
    api.on_open_link(|i| {
        if let Some(l) = LINKS.get(i as usize) {
            open_outside(l.to_string());
        }
    });
}

/// Opens a file or a page with the program that the user has chosen for it.
pub fn open_outside(target: String) {
    // Own scope and thread: the program may stay open longer than Resguard.
    std::thread::spawn(move || {
        let args = ["--user", "--scope", "--quiet", "--slice=app.slice", "--", "xdg-open", &target];
        if let Err(e) = units::run("systemd-run", &args) {
            post(move |a| a.say(&trf("Cannot open the file: {}", &[first_line(&e)]), true));
        }
    });
}

impl App {
    /// Once a day.
    pub(super) fn look_for_update(&mut self) {
        if self.config.general.check_updates && self.updates.due() {
            self.ask_github(false);
        }
    }

    fn ask_github(&mut self, by_hand: bool) {
        if self.about.looking {
            return;
        }
        self.updates.start();
        self.about.looking = true;
        self.about.failed = false;
        self.show_update();
        std::thread::spawn(move || {
            let answer = update::latest();
            post(move |a| {
                a.about.looking = false;
                match answer {
                    Ok(latest) => a.updates.found(latest),
                    // Often there is just no connection; it is tried again later.
                    Err(e) => {
                        a.about.failed = by_hand;
                        eprintln!("resguard: no answer about new versions: {e}");
                    }
                }
                a.show_update();
            });
        });
    }

    pub(super) fn show_update(&self) {
        let Some(w) = &self.window else { return };
        let on = self.config.general.check_updates;
        let newer = self.updates.newer_than(crate::VERSION);
        w.set_check_updates(on);
        w.set_upgrade(on && newer.is_some());
        w.set_upgrading(self.about.upgrading);
        let live = w.global::<Live>();
        live.set_newer(newer.is_some());
        live.set_looking(self.about.looking);
        let state = match (newer, self.updates.last()) {
            _ if self.about.looking => tr("Asking GitHub…"),
            _ if self.about.failed => tr("GitHub did not answer. Is there a connection?"),
            (Some(v), _) => trf("Version {} is available.", &[v]),
            (None, None) => tr("Not checked yet."),
            (None, Some((_, v))) if !update::is_a_release(crate::VERSION) => trf("Built from the source code. The newest release is {}.", &[v]),
            _ => tr("This is the newest version."),
        };
        live.set_update_state(state.into());
        live.set_update_checked(self.updates.last().map_or(String::new(), |(t, _)| trf("Last checked: {}", &[&date_and_clock(t)])).into());
    }

    fn upgrade(&mut self) {
        let Some(release) = self.updates.newer_than(crate::VERSION).map(String::from) else { return };
        if self.about.upgrading {
            return;
        }
        self.about.upgrading = true;
        self.show_update();
        // Not in the queue of the other jobs: limits must still work during the download.
        std::thread::spawn(move || {
            let result = update::install(&release);
            post(move |a| {
                a.about.upgrading = false;
                a.show_update();
                if let Err(e) = result {
                    eprintln!("resguard: upgrade: {e}");
                    a.say(&tr("The upgrade did not work. Details: journalctl --user -u resguard-upgrade"), true);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_stay_inside_the_profile() {
        assert!(LINKS.iter().all(|l| l.starts_with(LINKS[0])));
        assert!(LINKS[1..].iter().all(|l| l.starts_with(PROJECT)));
    }
}
