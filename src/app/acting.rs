//! One way for all changes on request: a question with a preview, the result, and "Undo".

use super::{App, first_line, post};
use crate::act::Act;
use crate::events::{Entry, What};
use crate::history::now;
use crate::i18n::tr;
use crate::{Api, Dashboard, Live};
use slint::ComponentHandle;

#[derive(Default)]
pub struct Acting {
    /// With the number of the entry in the history that it takes back.
    asked: Option<(Act, Option<usize>)>,
    /// 0 closed, 1 question, 2 working, 3 done, 4 failed
    state: i32,
    text: String,
    /// Entry of the last result, for "Undo" in the question itself.
    last: Option<usize>,
}

impl App {
    /// Nothing happens before the user says yes.
    pub(super) fn propose(&mut self, act: Act) {
        self.propose_back(act, None);
    }

    fn propose_back(&mut self, act: Act, takes_back: Option<usize>) {
        if self.acting.state == 2 {
            return self.say(&tr("Wait until the last action has ended."), true);
        }
        self.acting = Acting { asked: Some((act, takes_back)), state: 1, ..Acting::default() };
        self.show_question();
    }

    fn show_question(&self) {
        let (Some(w), Some((act, _))) = (&self.window, &self.acting.asked) else { return };
        let (live, a) = (w.global::<Live>(), &self.acting);
        live.set_ask_title(act.title().into());
        live.set_ask_text(if a.state == 1 { act.effect() } else { a.text.clone() }.into());
        live.set_ask_command(act.shown().into());
        live.set_ask_can_undo(if a.state == 1 { act.undo().is_some() } else { a.last.is_some() });
        live.set_ask_loses(act.loses());
        live.set_ask_state(a.state);
    }

    fn run_asked(&mut self) {
        let Some((act, takes_back)) = self.acting.asked.clone().filter(|_| self.acting.state == 1) else { return };
        self.acting.state = 2;
        self.show_question();
        // Own thread: the password question may stay open for a long time.
        std::thread::spawn(move || {
            let result = act.run();
            post(move |a| a.acted(&act, takes_back, result));
        });
    }

    fn acted(&mut self, act: &Act, takes_back: Option<usize>, result: Result<Option<String>, String>) {
        let (what, text) = match &result {
            Ok(None) => (What::Action, act.title()),
            Ok(Some(rest)) => (What::Action, format!("{}. {}", act.title(), first_line(rest))),
            Err(e) => (What::Failed, format!("{}: {}", act.title(), first_line(e))),
        };
        if let (Ok(_), Some(n)) = (&result, takes_back) {
            self.events.undone(n);
        }
        let undo = act.undo().filter(|_| result.is_ok());
        let can_undo = undo.is_some();
        self.acting.last = Some(self.record(what, text, act.shown(), undo)).filter(|_| can_undo);
        self.acting.state = if result.is_ok() { 3 } else { 4 };
        self.acting.text = match result {
            Ok(rest) => rest.unwrap_or_else(|| tr("Done.")),
            Err(e) => e.lines().take(6).collect::<Vec<_>>().join("\n"),
        };
        self.show_question();
        self.look_again(act);
    }

    /// Adds to the history and returns the number of the entry.
    pub(super) fn record(&mut self, what: What, text: String, command: String, undo: Option<Act>) -> usize {
        self.events.put(Entry { time: now(), what, text, command, undo });
        self.show_events();
        self.events.numbered().next().map_or(0, |(n, _)| n)
    }

    /// The page shows what is true now.
    fn look_again(&mut self, act: &Act) {
        match act {
            Act::Mount { .. } | Act::Unmount { .. } | Act::Connect { .. } | Act::Disconnect { .. } | Act::Firewall { .. } => {
                self.performance.look_again();
                self.show_performance();
            }
            Act::Container { .. } | Act::RemoveImage { .. } => self.load_docker(true),
            Act::Service { .. } => self.service_changed(),
            Act::Trash { files } => self.forget_duplicates(files),
            Act::Restore { .. } => {}
            Act::Pause { .. } | Act::Continue { .. } => {
                self.read_processes();
                self.show_process();
            }
        }
    }

    pub(super) fn undo_entry(&mut self, number: usize) {
        if let Some(act) = self.events.get(number).and_then(|e| e.undo.clone()) {
            self.propose_back(act, Some(number));
        }
    }

    pub(super) fn close_question(&mut self) {
        // A running action goes on and is in the history afterwards.
        if self.acting.state != 2 {
            self.acting = Acting::default();
        }
        if let Some(w) = &self.window {
            w.global::<Live>().set_ask_state(0);
        }
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_ask_yes(|| post(App::run_asked));
    api.on_ask_close(|| post(App::close_question));
    api.on_ask_undo(|| post(|a| {
        if let Some(n) = a.acting.last {
            a.undo_entry(n);
        }
    }));
    api.on_event_undo(|n| post(move |a| a.undo_entry(n.max(0) as usize)));
}
