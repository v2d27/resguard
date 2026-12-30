//! Warnings: the small window under the taskbar, notifications of Ubuntu, and silence for some hours.

use super::{App, NEXT_IS_TIP, heading, post, shown_name, update_model, with};
use crate::checks::Problem;
use crate::config::{Kind, Metric};
use crate::history::{clock, date, now, state_dir};
use crate::i18n::{self, tr, trf};
use crate::sample::{self, Level, Reading, level_of};
use crate::units::App as RunningApp;
use crate::{NoteView, Tip};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, SharedString, Timer, TimerMode};
use std::path::PathBuf;
use std::time::Duration;

/// More rows than this would hide too much of the screen.
const ROWS: usize = 6;
/// Choices besides the one from the settings, in minutes.
const SILENCES: [u64; 5] = [60, 120, 240, 480, 1440];

/// One warning in the window.
#[derive(Clone)]
pub struct Note {
    /// Position in `metrics`; `None` for a problem that is no value.
    metric: Option<usize>,
    /// Tells such problems apart.
    key: String,
    view: NoteView,
    page: i32,
}

/// The question before an automatic action.
pub struct Question {
    pub heading: String,
    pub detail: String,
    pub percent: f32,
}

#[derive(Default)]
pub struct Tips {
    window: Option<Tip>,
    notes: Vec<Note>,
    question: Option<Question>,
    timer: Timer,
    /// Seconds since 1970; kept in a file, so that it also holds after a restart.
    silent_until: i64,
}

fn silence_file() -> PathBuf {
    state_dir().join("silent")
}

pub fn minutes_text(m: u64) -> String {
    match m {
        60 => tr("1 hour"),
        m if m % 60 == 0 => trf("{} hours", &[&(m / 60).to_string()]),
        m => trf("{} min", &[&m.to_string()]),
    }
}

/// The same for the small window.
fn short_text(m: u64) -> SharedString {
    if m % 60 == 0 { trf("{} h", &[&(m / 60).to_string()]) } else { minutes_text(m) }.into()
}

fn detail(m: &Metric, r: &Reading) -> String {
    let value = sample::value_text(m.kind, r);
    match m.kind {
        Kind::Io => trf("Programs waited for the disk {} of the time.", &[&sample::percent_text(r)]),
        Kind::Disk => trf("{} used on {}", &[&value, &m.path]),
        Kind::Download | Kind::Upload => format!("{}, {value}", sample::main_text(m.kind, r)),
        _ => trf("{} used", &[&value]),
    }
}

impl Tips {
    pub fn load() -> Self {
        let text = std::fs::read_to_string(silence_file()).unwrap_or_default();
        // Never longer than the longest choice, whatever is in the file.
        let until = text.trim().parse().unwrap_or(0).min(now() + 86400);
        Self { silent_until: until, ..Self::default() }
    }
}

impl App {
    pub(super) fn is_quiet(&self) -> bool {
        self.tips.silent_until > now()
    }

    /// Minutes to choose from, shortest first.
    pub(super) fn silences(&self) -> Vec<u64> {
        let mut v = SILENCES.to_vec();
        v.push(self.config.alerts.snooze_minutes.clamp(1, 1440));
        v.sort();
        v.dedup();
        v
    }

    /// Empty while warnings are on.
    pub(super) fn silent_text(&self) -> String {
        let end = self.tips.silent_until;
        match self.is_quiet() {
            false => String::new(),
            true if date(end) == date(now()) => trf("Silent until {}", &[&clock(end)]),
            true => trf("Silent until {}", &[&trf("tomorrow {}", &[&clock(end)])]),
        }
    }

    /// No warnings for some minutes; 0 turns them on again.
    pub(super) fn silence(&mut self, minutes: u64) {
        self.tips.silent_until = if minutes == 0 { 0 } else { now() + minutes as i64 * 60 };
        let file = silence_file();
        let result = if minutes == 0 {
            std::fs::remove_file(&file)
        } else {
            std::fs::create_dir_all(state_dir()).and_then(|()| std::fs::write(&file, self.tips.silent_until.to_string()))
        };
        if let Err(e) = result.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
            eprintln!("resguard: silence: {e}");
        }
        self.close_warnings();
        self.update_tray();
        self.show_silence();
    }

    pub(super) fn show_silence(&self) {
        let Some(w) = &self.window else { return };
        w.set_silent(self.silent_text().into());
        let choices = self.silences().into_iter().map(|m| minutes_text(m).into()).collect();
        update_model(&w.get_silences(), choices, |m| w.set_silences(m));
    }

    // ---- new warnings ----

    pub(super) fn check_alerts(&mut self) {
        // Forgotten while nobody wants warnings: a value that waits for its warning makes every measurement expensive.
        if !self.config.alerts.enabled || self.is_quiet() {
            self.alerts.clear();
        }
        self.alerts.resize_with(self.config.metrics.0.len(), Default::default);
        if !self.config.alerts.enabled || self.is_quiet() {
            return;
        }
        let now = std::time::Instant::now();
        let mut new = vec![];
        for (i, m) in self.config.metrics.0.iter().enumerate().filter(|(_, m)| m.alert) {
            // Nobody knows whether this is much.
            if self.readings[i].guess {
                continue;
            }
            if let Some(l) = self.alerts[i].step(now, self.readings[i].percent, m, &self.config.alerts) {
                new.push((i, l));
            }
        }
        if !new.is_empty() {
            self.warn(new);
        }
        self.refresh_notes();
    }

    pub(super) fn warn(&mut self, new: Vec<(usize, Level)>) {
        let about_apps = |k: Kind| matches!(k, Kind::Cpu | Kind::Memory | Kind::Swap);
        if new.iter().any(|(i, _)| self.config.metrics.0.get(*i).is_some_and(|m| about_apps(m.kind))) {
            self.apps = self.app_sampler.read(&self.config.general.app_names);
        }
        let notes = new.iter().filter_map(|(i, l)| self.note(*i, *l)).collect();
        self.tell(notes);
    }

    pub(super) fn warn_problems(&mut self, new: Vec<Problem>) {
        if new.is_empty() {
            return;
        }
        let about = |p: Problem| Note {
            metric: None,
            key: p.key,
            page: p.page,
            // No bar and no number.
            view: NoteView { title: p.title.into(), detail: p.detail.into(), page_text: tr("See details").into(), percent: -1.0, level: p.level as i32, ..NoteView::default() },
        };
        self.tell(new.into_iter().map(about).collect());
    }

    fn tell(&mut self, notes: Vec<Note>) {
        for n in &notes {
            let l = if n.view.level == Level::Critical as i32 { Level::Critical } else { Level::Warn };
            self.describe_warning(l, format!("{}. {}", n.view.title, n.view.detail));
        }
        if self.config.alerts.notification {
            self.notify_ubuntu(&notes);
        }
        if self.config.alerts.tooltip {
            for n in notes {
                self.tips.notes.retain(|o| (o.metric, &o.key) != (n.metric, &n.key));
                self.tips.notes.push(n);
            }
            // The worst first, otherwise in the order of the settings.
            self.tips.notes.sort_by_key(|n| (-n.view.level, n.metric.unwrap_or(usize::MAX)));
            self.show_tip();
            self.hide_later();
        }
    }

    fn note(&self, i: usize, l: Level) -> Option<Note> {
        let (m, r) = (self.config.metrics.0.get(i)?, self.readings.get(i)?);
        // Memory and processor: the page where the cause can be ended.
        let (page, page_text) = match m.kind {
            Kind::Disk => (4, tr("Free space")),
            Kind::Io => (0, tr("See details")),
            Kind::Download | Kind::Upload => (73, tr("See details")),
            _ => (6, tr("See processes")),
        };
        let view = NoteView {
            title: heading(m, l).into(), detail: detail(m, r).into(), apps: self.heaviest(m.kind).into(), page_text: page_text.into(),
            percent: r.percent as f32, level: l as i32,
        };
        Some(Note { metric: Some(i), key: String::new(), view, page })
    }

    fn heaviest(&self, kind: Kind) -> String {
        let mut v: Vec<&RunningApp> = self.apps.iter().collect();
        let list = |v: &[&RunningApp], f: &dyn Fn(&RunningApp) -> String| {
            v.iter().take(3).map(|a| format!("{} {}", shown_name(a), f(a))).collect::<Vec<_>>().join(", ")
        };
        match kind {
            Kind::Cpu => {
                v.sort_by(|a, b| b.cores.total_cmp(&a.cores));
                list(&v, &|a| trf("{} cores", &[&format!("{:.1}", a.cores)]))
            }
            Kind::Memory | Kind::Swap => list(&v, &|a| sample::size(a.memory as f64)),
            _ => String::new(),
        }
    }

    /// One notification for everything that came up at the same time.
    fn notify_ubuntu(&self, notes: &[Note]) {
        let Some(first) = notes.first() else { return };
        let critical = notes.iter().any(|n| n.view.level == Level::Critical as i32);
        let (title, text) = if notes.len() == 1 {
            (first.view.title.to_string(), format!("{}\n{}", first.view.detail, first.view.apps))
        } else {
            let lines: Vec<String> = notes.iter().map(|n| format!("{}: {}", n.view.title, n.view.detail)).collect();
            (trf("{} warnings", &[&notes.len().to_string()]), lines.join("\n"))
        };
        self.job(move || {
            let urgency = if critical { "critical" } else { "normal" };
            if let Err(e) = crate::units::run("notify-send", &["-a", "Resguard", "-u", urgency, "--", &title, text.trim()]) {
                eprintln!("resguard: {e}");
            }
        });
    }

    // ---- the window ----

    pub(super) fn ask(&mut self, q: Question) -> bool {
        self.tips.question = Some(q);
        self.show_tip();
        self.tips.window.is_some()
    }

    pub(super) fn set_question_text(&mut self, text: String) {
        if let (Some(w), Some(q)) = (&self.tips.window, &mut self.tips.question) {
            w.set_detail(text.as_str().into());
            q.detail = text;
        }
    }

    pub(super) fn end_question(&mut self) {
        if self.tips.question.take().is_some() {
            self.show_tip();
        }
    }

    /// Two values changed their places.
    pub(super) fn swap_warnings(&mut self, i: usize, j: usize) {
        for n in &mut self.tips.notes {
            n.metric = n.metric.map(|m| if m == i { j } else if m == j { i } else { m });
        }
    }

    pub(super) fn close_warnings(&mut self) {
        self.tips.notes.clear();
        self.tips.timer.stop();
        self.show_tip();
    }

    fn hide_later(&mut self) {
        let visible = Duration::from_secs(self.config.alerts.visible_secs);
        self.tips.timer.start(TimerMode::SingleShot, visible, || {
            post(|a| {
                // Nothing disappears under the mouse.
                if a.tips.window.as_ref().is_some_and(Tip::get_in_use) {
                    a.hide_later();
                } else {
                    a.close_warnings();
                }
            });
        });
    }

    /// Current numbers in the warnings that are shown.
    fn refresh_notes(&mut self) {
        if self.tips.window.is_none() || self.tips.notes.is_empty() {
            return;
        }
        let mut notes = std::mem::take(&mut self.tips.notes);
        for n in &mut notes {
            let (Some(m), Some(r)) = (n.metric.and_then(|i| self.config.metrics.0.get(i)), n.metric.and_then(|i| self.readings.get(i))) else { continue };
            n.view.percent = r.percent as f32;
            n.view.level = (level_of(r, m) as i32).max(Level::Warn as i32);
            n.view.detail = detail(m, r).into();
        }
        self.tips.notes = notes;
        self.fill_tip();
    }

    fn fill_tip(&self) {
        let (Some(w), t) = (&self.tips.window, &self.tips) else { return };
        let worst = t.notes.iter().map(|n| n.view.level).max().unwrap_or(Level::Warn as i32);
        w.set_level(if t.question.is_some() { Level::Critical as i32 } else { worst });
        // Memory and swap have the same apps behind them; once is enough.
        let mut seen = vec![];
        let views = t.notes.iter().take(ROWS).map(|n| {
            let apps = if seen.contains(&n.view.apps) { SharedString::default() } else { n.view.apps.clone() };
            seen.push(n.view.apps.clone());
            NoteView { apps, ..n.view.clone() }
        });
        let more = t.notes.len().saturating_sub(ROWS);
        w.set_more(if more > 0 { trf("and {} more", &[&more.to_string()]) } else { String::new() }.into());
        update_model(&w.get_notes(), views.collect(), |m| w.set_notes(m));
    }

    /// Makes the window fit to the warnings and the question; without any of them it is gone.
    fn show_tip(&mut self) {
        if self.tips.notes.is_empty() && self.tips.question.is_none() {
            if let Some(w) = self.tips.window.take() {
                let _ = w.hide();
                // The parts of the window are freed a moment later.
                Timer::single_shot(Duration::from_secs(1), crate::memory::trim);
            }
            return;
        }
        let new = self.tips.window.is_none();
        if new {
            match self.new_tip() {
                Ok(w) => self.tips.window = Some(w),
                Err(e) => {
                    self.tips.notes.clear();
                    self.tips.question = None;
                    return eprintln!("resguard: warning window: {e}");
                }
            }
        }
        self.fill_tip();
        let Some(w) = &self.tips.window else { return };
        let choices = self.silences().into_iter().map(short_text).collect();
        update_model(&w.get_silences(), choices, |m| w.set_silences(m));
        w.set_question(self.tips.question.is_some());
        if let Some(q) = &self.tips.question {
            w.set_heading(q.heading.as_str().into());
            w.set_detail(q.detail.as_str().into());
            w.set_percent(q.percent);
        }
        if new && let Err(e) = w.show() {
            eprintln!("resguard: warning window: {e}");
            self.tips.window = None;
            return;
        }
        self.place_tip();
        // The final height is known after the first layout.
        Timer::single_shot(Duration::from_millis(60), || {
            with(|a| a.place_tip());
        });
    }

    fn new_tip(&mut self) -> Result<Tip, String> {
        NEXT_IS_TIP.set(true);
        let tip = Tip::new();
        if let Ok(t) = &tip {
            t.window(); // creates the native window settings now, while the flag is set
        }
        NEXT_IS_TIP.set(false);
        let tip = tip.map_err(|e| e.to_string())?;
        i18n::select(&self.config.general.language);
        tip.set_dark(self.config.general.theme != "light");
        tip.set_font(self.font());
        let text = |t: &str| SharedString::from(tr(t));
        tip.set_keep_text(text("Keep it running"));
        tip.set_act_text(text("Do it now"));
        // Later, because the window must not be dropped inside its own callback.
        tip.on_keep(|| post(App::keep_running));
        tip.on_act(|| post(App::act));
        tip.on_dismiss_all(|| post(App::close_warnings));
        tip.on_dismiss(|i| post(move |a| {
            if (i as usize) < a.tips.notes.len() {
                a.tips.notes.remove(i as usize);
                a.show_tip();
            }
        }));
        tip.on_open(|i| post(move |a| {
            if let Some(page) = a.tips.notes.get(i as usize).map(|n| n.page) {
                a.close_warnings();
                a.open(page);
            }
        }));
        tip.on_silence(|i| post(move |a| {
            if let Some(m) = a.silences().get(i as usize).copied() {
                a.silence(m);
            }
        }));
        Ok(tip)
    }

    fn place_tip(&self) {
        let Some(tip) = &self.tips.window else { return };
        let a = &self.config.alerts;
        let want = slint::LogicalSize::new(420.0, tip.get_needed().max(40.0)).to_physical(tip.window().scale_factor());
        if tip.window().size() != want {
            tip.window().set_size(want);
        }
        let screen = tip
            .window()
            .with_winit_window(|w| w.primary_monitor().or_else(|| w.available_monitors().next()))
            .flatten();
        let Some(screen) = screen else { return };
        let (pos, area) = (screen.position(), screen.size());
        let x = if a.corner.ends_with("left") {
            pos.x + a.margin_x
        } else {
            pos.x + area.width as i32 - want.width as i32 - a.margin_x
        };
        let y = if a.corner.starts_with("bottom") {
            pos.y + area.height as i32 - want.height as i32 - a.margin_y
        } else {
            pos.y + a.margin_y
        };
        tip.window().set_position(slint::PhysicalPosition::new(x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_silences() {
        assert_eq!([30, 60, 90, 120, 1440].map(minutes_text), ["30 min", "1 hour", "90 min", "2 hours", "24 hours"]);
        assert_eq!([30, 60, 1440].map(short_text), ["30 min", "1 h", "24 h"]);
    }
}
