//! Automatic actions: countdown, carrying them out, and the page that sets them up.

use super::{App, post, update_model, with};
use crate::auto::{self, Choice, Engine, Totals};
use crate::config::{ActionRule, What, When};
use crate::events::{self, Entry};
use crate::history::date_and_clock;
use crate::i18n::{tr, trf};
use crate::processes::{self as ps, Id, Process, ProcessSampler};
use crate::sample::{Level, size};
use crate::vitals::{CPU, MEMORY, SWAP};
use crate::{Api, Dashboard, EventView, Live, RuleRow, units};
use slint::{ComponentHandle, Timer, TimerMode};
use std::time::{Duration, Instant};

const WHEN: [When; 5] = [When::Memory, When::Processor, When::Swap, When::ProcessMemory, When::ProcessProcessor];
const WHAT: [What; 4] = [What::End, What::Force, What::Pause, What::Tell];

struct Pending {
    choice: Choice,
    name: String,
    at: Instant,
}

#[derive(Default)]
pub struct Auto {
    engine: Engine,
    sampler: ProcessSampler,
    list: Vec<Process>,
    stepped: Option<Instant>,
    /// When `list` was read.
    listed: Option<Instant>,
    pending: Option<Pending>,
    timer: Timer,
}

fn title(r: &ActionRule) -> String {
    let (p, s) = (format!("{:.0}%", r.percent), r.for_secs.to_string());
    let v: &[&str] = &[&p, &s];
    match r.when {
        When::Memory => trf("Memory of the computer over {} for {} seconds", v),
        When::Processor => trf("Processor of the computer over {} for {} seconds", v),
        When::Swap => trf("Swap of the computer over {} for {} seconds", v),
        When::ProcessMemory => trf("One process uses over {} of the memory for {} seconds", v),
        When::ProcessProcessor => trf("One process uses over {} of the processor for {} seconds", v),
    }
}

impl App {
    fn totals(&self) -> Totals {
        let v = self.latest_vitals();
        Totals {
            memory: v[MEMORY] as f64,
            processor: v[CPU] as f64,
            swap: v[SWAP] as f64,
            cores: self.sampler.cores,
            memory_bytes: self.sampler.mem_total,
        }
    }

    /// With every measurement: decides whether something has to happen.
    pub(super) fn step_actions(&mut self) {
        let page_open = self.tab() == Some(10);
        if !page_open && self.config.actions.rules.iter().all(|r| !r.enabled) {
            self.auto.engine.reset();
            return;
        }
        if self.auto.stepped.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        self.auto.stepped = Some(Instant::now());
        let t = self.totals();
        let old = self.auto.listed.is_none_or(|l| l.elapsed() >= self.auto.engine.every(&self.config.actions));
        if page_open || self.auto.engine.needs_processes(&self.config.actions, &t, old) {
            self.auto.listed = Some(Instant::now());
            self.auto.list = self.auto.sampler.read(&self.config.processes, self.sampler.mem_total, false);
        }
        let choice = self.auto.engine.step(Instant::now(), &self.config.actions, &t, &self.auto.list, &ps::full_name);
        if let Some(p) = &self.auto.pending {
            let gone = !ps::is_running(p.choice.id);
            if gone || !self.auto.engine.still_needed(&p.choice, &self.config.actions.rules) {
                self.stop_countdown();
            }
        } else if let Some(c) = choice {
            self.start_action(c);
        }
    }

    fn start_action(&mut self, choice: Choice) {
        let Some(p) = self.auto.list.iter().find(|p| p.id == choice.id) else { return };
        let name = format!("{} ({})", ps::full_name(p), size(p.memory as f64));
        let rule = &self.config.actions.rules[choice.rule];
        let percent = auto::usage(rule.when, p, &self.totals()) as f32;
        if rule.what == What::Tell {
            let text = format!("{}: {name}", title(rule));
            self.auto.engine.keep_running(choice.id, Instant::now(), &self.config.actions);
            self.events.add(events::What::Warning, text.clone());
            if !self.is_quiet() {
                self.notify(&tr("Usage is too high"), &text);
            }
            return;
        }
        self.auto.pending = Some(Pending { choice, name, at: Instant::now() });
        if self.config.actions.countdown_secs == 0 {
            return self.act();
        }
        let heading = title(rule);
        let detail = self.countdown_text();
        if !self.ask(super::tips::Question { heading, detail, percent }) {
            // Without the question nobody could say no, so nothing is done.
            self.auto.pending = None;
            self.auto.engine.rest(Instant::now(), &self.config.actions);
            return;
        }
        self.auto.timer.start(TimerMode::Repeated, Duration::from_millis(500), || {
            with(App::count_down);
        });
    }

    fn seconds_left(&self) -> u64 {
        let passed = self.auto.pending.as_ref().map_or(0, |p| p.at.elapsed().as_secs());
        self.config.actions.countdown_secs.saturating_sub(passed)
    }

    fn countdown_text(&self) -> String {
        let Some(p) = &self.auto.pending else { return String::new() };
        let left = self.seconds_left().to_string();
        match self.config.actions.rules.get(p.choice.rule).map(|r| r.what) {
            Some(What::Pause) => trf("{} will be paused in {} seconds.", &[&p.name, &left]),
            _ => trf("{} will be ended in {} seconds. Unsaved work in it is lost.", &[&p.name, &left]),
        }
    }

    fn count_down(&mut self) {
        // Ended by itself or by somebody else: nothing is left to ask about.
        let gone = |p: &Pending| !std::path::Path::new("/proc").join(p.choice.id.pid.to_string()).exists();
        if self.auto.pending.as_ref().is_some_and(gone) {
            return self.stop_countdown();
        }
        if self.seconds_left() == 0 {
            return self.act();
        }
        self.set_question_text(self.countdown_text());
    }

    fn stop_countdown(&mut self) {
        self.auto.timer.stop();
        self.auto.pending = None;
        self.end_question();
    }

    pub(super) fn keep_running(&mut self) {
        if let Some(p) = &self.auto.pending {
            self.events.add(events::What::Action, trf("Kept running on your request: {}", &[&p.name]));
            self.auto.engine.keep_running(p.choice.id, Instant::now(), &self.config.actions);
        }
        self.stop_countdown();
    }

    pub(super) fn act(&mut self) {
        let Some(p) = self.auto.pending.take() else { return };
        self.stop_countdown();
        self.auto.engine.rest(Instant::now(), &self.config.actions);
        let Some(rule) = self.config.actions.rules.get(p.choice.rule).cloned() else { return };
        // The list may be some seconds old; the rules for protected processes hold until the end.
        let allowed = self.auto.list.iter().any(|x| x.id == p.choice.id && x.mine && !x.protected);
        if !allowed || !ps::is_running(p.choice.id) {
            return;
        }
        let result = if rule.what == What::Pause { ps::signal(p.choice.id, libc::SIGSTOP) } else { ps::end(p.choice.id, false) };
        if rule.what == What::Pause {
            // It keeps its memory, so without this it would be chosen again and again.
            self.auto.engine.keep_running(p.choice.id, Instant::now(), &self.config.actions);
        }
        match result {
            Ok(()) => {
                let done = if rule.what == What::Pause { trf("Paused: {}", &[&p.name]) } else { trf("Ended: {}", &[&p.name]) };
                self.events.add(events::What::Action, format!("{done}. {}", title(&rule)));
                self.notify(&done, &title(&rule));
            }
            Err(e) => self.events.add(events::What::Failed, format!("{}: {e}", p.name)),
        }
        if rule.what == What::Force {
            let (id, name) = (p.choice.id, p.name);
            Timer::single_shot(Duration::from_secs(self.config.processes.force_after_secs.max(1)), move || {
                with(|a| a.force(id, &name));
            });
        }
        self.show_events();
    }

    fn force(&mut self, id: Id, name: &str) {
        if ps::is_running(id) {
            let what = match ps::end(id, true) {
                Ok(()) => (events::What::Action, trf("Did not react and was forced to end: {}", &[name])),
                Err(e) => (events::What::Failed, format!("{name}: {e}")),
            };
            self.events.add(what.0, what.1);
        }
    }

    pub(super) fn notify(&self, heading: &str, text: &str) {
        let (h, t) = (heading.to_string(), text.to_string());
        self.job(move || {
            if let Err(e) = units::run("notify-send", &["-a", "Resguard", "--", &h, &t]) {
                eprintln!("resguard: {e}");
            }
        });
    }

    // ---- page ----

    pub(super) fn show_actions(&self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let (c, t) = (&self.config.actions, self.totals());
        let row = |r: &ActionRule| {
            let now = auto::target(r, c, &t, &self.auto.list, &|_| false, &ps::full_name);
            RuleRow {
                enabled: r.enabled,
                title: title(r).into(),
                when: WHEN.iter().position(|w| *w == r.when).unwrap_or(0) as i32,
                percent: r.percent as f32,
                for_secs: r.for_secs as i32,
                what: WHAT.iter().position(|w| *w == r.what).unwrap_or(0) as i32,
                programs: r.programs.join(", ").into(),
                now: match now {
                    Some(p) => trf("Would choose now: {}, {} of the computer", &[&ps::full_name(p), &format!("{:.0}%", auto::share(r.when, p, &t))]),
                    None => tr("No process fits now."),
                }
                .into(),
            }
        };
        update_model(&live.get_rules(), c.rules.iter().map(row).collect(), |m| live.set_rules(m));
        live.set_countdown(c.countdown_secs as i32);
        live.set_rest(c.rest_secs as i32);
        let never = c.never.join(", ");
        if split(&live.get_never()) != c.never {
            live.set_never(never.into());
        }
    }

    pub(super) fn show_events(&self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let view = |(n, e): (usize, &Entry)| {
            let (level, kind) = match e.what {
                events::What::Warning => (1, tr("Warning")),
                events::What::Critical => (2, tr("Critical")),
                events::What::Action => (0, tr("Action")),
                events::What::Failed => (2, tr("Failed")),
            };
            EventView {
                time: date_and_clock(e.time).into(), level, kind: kind.into(), text: e.text.as_str().into(),
                command: e.command.as_str().into(), number: n as i32, can_undo: e.undo.is_some(),
            }
        };
        update_model(&live.get_events(), self.events.numbered().take(100).map(view).collect(), |m| live.set_events(m));
        let done = self.events.numbered().filter(|(_, e)| matches!(e.what, events::What::Action | events::What::Failed));
        update_model(&live.get_done(), done.take(100).map(view).collect(), |m| live.set_done(m));
    }

    fn change_rule(&mut self, i: i32, f: impl FnOnce(&mut ActionRule)) {
        if let Some(r) = self.config.actions.rules.get_mut(i as usize) {
            f(r);
            self.rules_changed();
        }
    }

    fn rules_changed(&mut self) {
        // The positions may mean other rules now.
        self.auto.engine.reset();
        self.stop_countdown();
        self.save();
        self.show_actions();
    }

    pub(super) fn describe_warning(&mut self, l: Level, text: String) {
        let what = if l == Level::Critical { events::What::Critical } else { events::What::Warning };
        self.events.add(what, text);
        self.show_events();
    }
}

pub fn split(t: &str) -> Vec<String> {
    t.split(',').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect()
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_action_enable(|i, on| post(move |a| a.change_rule(i, |r| r.enabled = on)));
    api.on_action_set(|i, field, v| post(move |a| a.change_rule(i, |r| match field.as_str() {
        "when" => r.when = WHEN[(v.max(0) as usize).min(WHEN.len() - 1)],
        "what" => r.what = WHAT[(v.max(0) as usize).min(WHAT.len() - 1)],
        "percent" => r.percent = v as f64,
        _ => r.for_secs = v.max(0) as u64,
    })));
    api.on_action_programs(|i, t| post(move |a| {
        // Not through `show_actions`: that would write into the field while somebody types.
        if let Some(r) = a.config.actions.rules.get_mut(i as usize) {
            r.programs = split(&t);
            a.auto.engine.reset();
            a.save();
        }
    }));
    api.on_action_never(|t| post(move |a| {
        a.config.actions.never = split(&t);
        a.auto.engine.reset();
        a.save();
    }));
    api.on_action_add(|| post(|a| {
        a.config.actions.rules.push(ActionRule::new(When::Memory, 90.0, 30));
        a.rules_changed();
    }));
    api.on_action_remove(|i| post(move |a| {
        if (i as usize) < a.config.actions.rules.len() {
            a.config.actions.rules.remove(i as usize);
            a.rules_changed();
        }
    }));
    api.on_events_clear(|| post(|a| {
        a.events.clear();
        a.show_events();
    }));
}
