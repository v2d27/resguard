//! Why is it slow, the report, and warnings about something else than usage.

use super::{App, model, post};
use crate::checks::{self, Problem};
use crate::diagnosis;
use crate::{Api, Dashboard, Live, ReasonView};
use slint::ComponentHandle;
use std::time::Instant;

impl App {
    fn diagnose(&mut self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        if live.get_diagnosis_state() == 1 {
            return;
        }
        live.set_diagnosis_state(1);
        let (settings, limit) = (self.config.processes.clone(), self.config.checks.temperature_limit);
        let (growing, computer) = (self.performance.growth.names(), self.performance.computer.clone());
        std::thread::spawn(move || {
            let mut f = diagnosis::measure(&settings, limit);
            f.growing = growing;
            post(move |a| {
                let Some(w) = &a.window else { return };
                let found = diagnosis::reasons(&f, limit);
                let live = w.global::<Live>();
                live.set_report(diagnosis::report(&f, &computer, &found).into());
                live.set_reasons(model(found.into_iter().map(|r| ReasonView { level: r.level, title: r.title.into(), text: r.text.into(), page: r.page }).collect()));
                live.set_diagnosis_state(2);
            });
        });
    }

    pub(super) fn open_diagnosis(&mut self) {
        if self.window.as_ref().is_some_and(|w| w.global::<Live>().get_diagnosis_state() == 0) {
            self.diagnose();
        }
    }

    /// Runs with every measurement; almost always there is nothing to do.
    pub(super) fn check_problems(&mut self) {
        if !self.config.alerts.enabled || self.is_quiet() {
            return;
        }
        let now = Instant::now();
        if let Some(p) = self.watcher.heat(now, &self.config.checks, checks::processor_heat) {
            let new = self.watcher.new_ones(now, vec![p], false);
            self.warn_problems(new);
        }
        let c = &self.config.checks;
        if !(c.disk_health || c.failed_services || c.certificates) || !self.watcher.is_due(now) {
            return;
        }
        let (c, certificates) = (c.clone(), self.watcher.certificates_due(now));
        std::thread::spawn(move || {
            let found: Vec<Problem> = checks::look(&c, certificates);
            post(move |a| {
                // Silenced in the meantime: they come at the next look.
                if a.config.alerts.enabled && !a.is_quiet() {
                    let new = a.watcher.new_ones(Instant::now(), found, true);
                    a.warn_problems(new);
                }
                // The answers of the other programs were much bigger than what is kept.
                crate::memory::trim();
            });
        });
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_diagnose(|| post(App::diagnose));
    api.on_show_page(|page| post(move |a| a.open(page)));
    api.on_report_save(|| post(|a| {
        let Some(w) = &a.window else { return };
        let text = w.global::<Live>().get_report().to_string();
        a.export("report", "txt", move |path| std::fs::write(path, text).map_err(|e| e.to_string()));
    }));
}
