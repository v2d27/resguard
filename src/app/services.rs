//! The Services page.

use super::performance::fact;
use super::sorting::Column;
use super::{App, duration, first_line, post, short_duration, update_model};
use crate::events::What;
use crate::history::{clock, date, now};
use crate::i18n::{tr, trf};
use crate::sample::size;
use crate::services::{self, Service};
use crate::{Api, Dashboard, Live, ServiceView, logs};
use slint::ComponentHandle;
use std::time::Instant;

#[derive(Default)]
pub struct Services {
    list: Vec<Service>,
    at: Option<Instant>,
    loading: bool,
    /// State, owner, text.
    filter: (i32, i32, String),
    open: Option<(String, bool)>,
    part: i32,
    busy: bool,
}

impl App {
    /// `seconds`: how old the list may be.
    pub(super) fn load_services(&mut self, seconds: u64) {
        let s = &mut self.services;
        if s.loading || s.at.is_some_and(|t| t.elapsed().as_secs() < seconds) {
            return;
        }
        s.loading = true;
        std::thread::spawn(|| {
            let r = services::list();
            post(move |a| {
                a.services.loading = false;
                a.services.at = Some(Instant::now());
                match r {
                    Ok(list) => {
                        let bad = list.iter().filter(|s| s.state == "failed").count();
                        a.performance.services = Some((list.iter().filter(|s| s.is_running()).count(), bad));
                        a.services.list = list;
                    }
                    Err(e) => a.say(first_line(&e), true),
                }
                a.show_services();
            });
        });
    }

    fn service_view(&self, s: &Service) -> ServiceView {
        let starting = s.state == "activating" || s.state == "deactivating";
        ServiceView {
            name: s.name.as_str().into(),
            about: s.about.as_str().into(),
            user: s.user,
            state: match s.state.as_str() {
                "active" if s.detail == "exited" => tr("Done"),
                "active" => tr("Running"),
                "failed" => tr("Failed"),
                "inactive" => tr("Not running"),
                other => other.to_string(),
            }
            .into(),
            level: if s.state == "failed" { 2 } else { starting as i32 },
            memory: s.memory.map(|m| size(m as f64)).unwrap_or_default().into(),
            cpu: s.cpu_secs.map(|c| format!("{c:.0} s")).unwrap_or_default().into(),
            duration: s.running_secs(now()).map(short_duration).unwrap_or_default().into(),
            at_start: match s.at_start.as_str() {
                "enabled" | "enabled-runtime" => tr("Yes"),
                "disabled" => tr("No"),
                "masked" => tr("Blocked"),
                _ => tr("When needed"),
            }
            .into(),
            running: s.is_running(),
            enabled: s.at_start == "enabled",
            can_enable: matches!(s.at_start.as_str(), "enabled" | "disabled"),
            can_reload: s.can_reload,
            protected: services::is_protected(&s.name, &self.config.services.protected),
        }
    }

    pub(super) fn show_services(&self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let s = &self.services;
        let (state, owner, find) = (s.filter.0, s.filter.1, s.filter.2.to_lowercase());
        let mut list: Vec<&Service> = s.list.iter()
            .filter(|s| match state { 1 => s.is_running(), 2 => s.state == "failed", 3 => s.state == "inactive", _ => true })
            .filter(|s| owner == 0 || s.user)
            .filter(|s| find.is_empty() || s.name.to_lowercase().contains(&find) || s.about.to_lowercase().contains(&find))
            .collect();
        let (order, time) = (self.orders.services, now());
        match order.column {
            Column::Name => list.sort_by(|a, b| order.texts(&a.name, &b.name)),
            Column::Duration => list.sort_by(|a, b| order.numbers(a.running_secs(time), b.running_secs(time))),
            Column::Memory => list.sort_by(|a, b| order.numbers(a.memory.map(|m| m as f64), b.memory.map(|m| m as f64))),
            Column::Usual | Column::Processor => {}
        }
        let views: Vec<ServiceView> = list.into_iter().map(|s| self.service_view(s)).collect();
        live.set_services_loading(s.list.is_empty());
        live.set_services_count(trf("{} of {} services", &[&views.len().to_string(), &s.list.len().to_string()]).into());
        update_model(&live.get_services(), views, |m| live.set_services(m));
        self.show_service();
    }

    fn opened_service(&self) -> Option<&Service> {
        let (name, user) = self.services.open.as_ref()?;
        self.services.list.iter().find(|s| s.name == *name && s.user == *user)
    }

    fn show_service(&self) {
        let (Some(w), Some(s)) = (&self.window, self.opened_service()) else { return };
        let live = w.global::<Live>();
        let facts = vec![
            fact("State", format!("{} ({})", self.service_view(s).state, s.detail)),
            fact("Belongs to", if s.user { tr("Me") } else { tr("The computer") }),
            fact("Starts with Ubuntu", self.service_view(s).at_start),
            fact("Memory", s.memory.map_or("-".into(), |m| size(m as f64))),
            fact("Processor time", s.cpu_secs.map_or("-".into(), |c| format!("{c:.1} s"))),
            fact("Main process", if s.pid > 0 { s.pid.to_string() } else { "-".into() }),
            fact("Running for", s.running_secs(now()).map_or("-".into(), |t| format!("{} ({} {})", duration(t), date(s.started), clock(s.started)))),
            fact("Time to start", if s.started > 0 { format!("{:.2} s", s.start_secs) } else { "-".into() }),
            fact("Started again by itself", trf("{} times", &[&s.restarts.to_string()])),
        ];
        live.set_service(self.service_view(s));
        live.set_service_busy(self.services.busy);
        update_model(&live.get_service_facts(), facts, |m| live.set_service_facts(m));
        live.set_service_part(self.services.part);
    }

    fn load_service_text(&mut self) {
        let Some((name, user)) = self.services.open.clone() else { return };
        let part = self.services.part;
        if let Some(w) = &self.window {
            w.global::<Live>().set_service_text(tr("Loading…").into());
        }
        std::thread::spawn(move || {
            let text = match part {
                0 => match logs::read(168, Some((&name, user)), false) {
                    Ok(Some(l)) if !l.is_empty() => l.iter().take(300)
                        .map(|e| format!("{} {}  {}", date(e.time / 1_000_000), clock(e.time / 1_000_000), e.message)).collect::<Vec<_>>().join("\n"),
                    Ok(Some(_)) => tr("Nothing was written in the last 7 days."),
                    Ok(None) => tr("Your account may not read this log. The Logs page can read it with an administrator password."),
                    Err(e) => e,
                },
                1 => services::configuration(&name, user),
                _ => {
                    let (needs, needed) = services::dependencies(&name, user);
                    let list = |v: Vec<String>| if v.is_empty() { tr("Nothing") } else { v.join("\n") };
                    format!("{}\n{}\n\n{}\n{}", tr("Needs:"), list(needs), tr("Needed by:"), list(needed))
                }
            };
            post(move |a| {
                // Another service or part may have been opened in the meantime.
                if let Some(w) = a.window.as_ref().filter(|_| a.services.open == Some((name, user)) && a.services.part == part) {
                    w.global::<Live>().set_service_text(text.into());
                }
            });
        });
    }

    fn service_do(&mut self, verb: &str) {
        let Some(s) = self.opened_service().cloned() else { return };
        if self.services.busy || services::is_protected(&s.name, &self.config.services.protected) {
            return;
        }
        self.services.busy = true;
        self.show_service();
        let verb = verb.to_string();
        // Own thread: the password question may stay open for a long time.
        std::thread::spawn(move || {
            let r = services::act(&s.name, s.user, &verb);
            post(move |a| {
                a.services.busy = false;
                match r {
                    Ok(()) => {
                        a.events.add(What::Action, format!("{}: {verb}", s.name));
                        a.say(&trf("{}: done.", &[&s.name]), false);
                    }
                    Err(e) if e.contains("authentication") || e.contains("denied") || e.contains("authorized") => {
                        a.say(&tr("Not changed: administrator permission was not given."), true);
                    }
                    Err(e) => {
                        a.events.add(What::Failed, format!("{}: {verb}: {}", s.name, first_line(&e)));
                        a.say(first_line(&e), true);
                    }
                }
                a.services.at = None;
                a.load_services(0);
                a.load_service_text();
                a.show_service();
            });
        });
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_services_filter(|state, owner, text| post(move |a| {
        a.services.filter = (state, owner, text.trim().into());
        a.show_services();
    }));
    api.on_service_open(|name, user| post(move |a| {
        a.services.open = Some((name.into(), user));
        a.services.part = 0;
        a.show_service();
        if let Some(w) = &a.window {
            w.global::<Live>().set_service_open(true);
        }
        a.load_service_text();
    }));
    api.on_service_part(|part| post(move |a| {
        a.services.part = part;
        a.show_service();
        a.load_service_text();
    }));
    api.on_service_do(|verb| post(move |a| a.service_do(&verb)));
}
