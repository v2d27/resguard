//! Connects measurements, taskbar item, windows and limits. Runs on the UI thread.

mod about;
mod acting;
mod actions;
mod charts;
mod cleaning;
#[path = "app/docker.rs"]
mod docker_page;
#[path = "app/duplicates.rs"]
mod duplicates_page;
#[path = "app/diagnosis.rs"]
mod diagnosis_page;
#[path = "app/disk.rs"]
mod disk_page;
#[path = "app/logs.rs"]
mod logs_page;
mod performance;
mod sorting;
mod tips;
#[path = "app/processes.rs"]
mod process_page;
#[path = "app/services.rs"]
mod services_page;
#[path = "app/security.rs"]
mod security_page;

use crate::alerts::State;
use crate::config::{Config, Format, Gesture, Kind, Labels, Metric};
use crate::events::{Events, What};
use crate::i18n::{self, tr, trf};
use crate::icons::{self, Glyph};
use crate::limits::{self, Applied, Machine};
use crate::processes::{self, Id, Process, ProcessSampler, Reason};
use crate::sample::{self, Level, Reading, Sampler, level_of};
use crate::tray::{self, Event, Tray};
use crate::units::{self, App as RunningApp, AppSampler};
use crate::update::Updates;
use crate::{Api, AppView, Dashboard, Live, MetricView, ProcessView, RuleView, SettingView, system};
use ksni::blocking::Handle;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub use tips::minutes_text;
use sorting::Column;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Set while the warning window is created, see the hook in `main`.
    pub static NEXT_IS_TIP: Cell<bool> = const { Cell::new(false) };
    /// Copy for `rule_text`, which the window may call while it draws.
    static MACHINE: Cell<Machine> = const { Cell::new(Machine { cores: 1.0, memory: 0, swap: 0 }) };
}

type Job = Box<dyn FnOnce() + Send>;
const CORNERS: [&str; 4] = ["top-right", "top-left", "bottom-right", "bottom-left"];
const SERVICE: &str = "resguard.service";

pub struct App {
    config: Config,
    path: PathBuf,
    changed_at: Option<SystemTime>,
    sampler: Sampler,
    app_sampler: AppSampler,
    apps: Vec<RunningApp>,
    readings: Vec<Reading>,
    process_sampler: ProcessSampler,
    processes: Vec<Process>,
    process_filter: String,
    orders: sorting::Orders,
    /// Processes that were asked to end, and when.
    ending: HashMap<Id, Instant>,
    history: Vec<VecDeque<f32>>,
    /// When the values of `history` were measured.
    times: VecDeque<i64>,
    alerts: Vec<State>,
    tips: tips::Tips,
    tray: Option<Handle<Tray>>,
    tray_shown: Option<Tray>,
    /// When the taskbar got its text, and the values in it.
    tray_values: (Instant, Vec<Reading>),
    window: Option<Dashboard>,
    tick: Timer,
    message_timer: Timer,
    worker: Sender<Job>,
    applied: Arc<Mutex<Applied>>,
    limits_at: Option<Instant>,
    /// Last look for caches to give back.
    tidied: Instant,
    system_now: Vec<Option<i64>>,
    system_new: BTreeMap<String, i64>,
    cleaning: cleaning::Cleaning,
    updates: Updates,
    about: about::About,
    performance: performance::Performance,
    opened: process_page::Opened,
    services: services_page::Services,
    logs: logs_page::Logs,
    disk: disk_page::Disk,
    duplicates: duplicates_page::Duplicates,
    docker: docker_page::Docker,
    security: security_page::Security,
    watcher: crate::checks::Watcher,
    acting: acting::Acting,
    auto: actions::Auto,
    events: Events,
}

fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut a) => a.as_mut().map(f),
        Err(_) => {
            eprintln!("resguard: event skipped, the app was busy");
            None
        }
    })
}

/// Runs on the UI thread later; usable from any thread.
fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with(f);
    });
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

pub fn handle(e: Event) {
    match e {
        Event::Toggle => {
            with(|a| a.choose_format(None));
        }
        Event::Open(tab) => {
            with(|a| a.open(tab));
        }
        Event::Silence(minutes) => {
            with(|a| a.silence(minutes));
        }
        Event::Interval(secs) => {
            with(|a| a.option("refresh", secs as i32));
        }
        Event::Panel(i, on) => {
            with(|a| a.metric_panel(i, on));
        }
        Event::Quit => {
            with(|a| {
                if !a.config.limits.keep_on_exit {
                    clear_limits(&mut a.applied.lock().unwrap());
                }
                if let Some(t) = a.tray.take() {
                    t.shutdown().wait();
                }
            });
            let _ = slint::quit_event_loop();
        }
    }
}

/// Sent by the GNOME helper extension.
pub fn left_click() {
    if let Some(e) = with(|a| tray::event_of(a.config.panel.click)).flatten() {
        handle(e);
    }
}

pub fn test_warning() {
    with(|a| {
        // Two of them, to see how several warnings look together.
        let shown = |(_, m): &(usize, &Metric)| matches!(m.kind, Kind::Memory | Kind::Disk);
        let mut v: Vec<_> = a.config.metrics.0.iter().enumerate().filter(shown).map(|(i, _)| (i, Level::Warn)).take(2).collect();
        if v.is_empty() {
            v.push((0, Level::Warn));
        }
        a.warn(v);
    });
}

pub fn status() -> String {
    with(|a| sample::without_signs(&a.label())).unwrap_or_default()
}

pub fn clear_limits(applied: &mut Applied) {
    for e in limits::sync(applied, BTreeMap::new(), &units::user_units()) {
        eprintln!("resguard: {e}");
    }
}

pub fn start(open: Option<i32>) -> Result<(), String> {
    let path = Config::path();
    let (config, problem) = match Config::load(&path) {
        Ok(c) => (c, None),
        // Never overwrite a file with a typing mistake: run with defaults and tell the user.
        Err(e) => (Config::default(), Some(e)),
    };
    let (worker, jobs) = channel::<Job>();
    std::thread::spawn(move || jobs.into_iter().for_each(|j| j()));
    let mut app = App {
        changed_at: modified(&path),
        path,
        sampler: Sampler::new(),
        app_sampler: AppSampler::default(),
        apps: vec![],
        readings: vec![],
        process_sampler: ProcessSampler::default(),
        processes: vec![],
        process_filter: String::new(),
        orders: sorting::Orders::default(),
        ending: HashMap::new(),
        history: vec![],
        times: VecDeque::new(),
        alerts: vec![],
        tips: tips::Tips::load(),
        tray: None,
        tray_shown: None,
        tray_values: (Instant::now(), vec![]),
        window: None,
        tick: Timer::default(),
        message_timer: Timer::default(),
        worker,
        applied: Arc::new(Mutex::new(Applied::load())),
        limits_at: None,
        tidied: Instant::now(),
        system_now: vec![],
        system_new: BTreeMap::new(),
        cleaning: cleaning::Cleaning::default(),
        updates: Updates::load(),
        about: about::About::default(),
        performance: performance::Performance::default(),
        opened: process_page::Opened::default(),
        services: services_page::Services::default(),
        logs: logs_page::Logs::default(),
        disk: disk_page::Disk::default(),
        duplicates: Default::default(),
        docker: Default::default(),
        security: Default::default(),
        watcher: Default::default(),
        acting: Default::default(),
        auto: actions::Auto::default(),
        events: Events::load(crate::history::state_dir().join("events.jsonl")),
        config,
    };
    i18n::select(&app.config.general.language);
    app.measure();
    let first = app.tray_state();
    app.tray = Some(tray::start(first.clone())?);
    app.tray_shown = Some(first);
    app.restart_tick();
    if let Some(e) = problem {
        app.open(5);
        app.say(&trf("Settings file has a mistake, defaults are used: {}", &[first_line(&e)]), true);
    } else if let Some(tab) = open {
        app.open(tab);
    }
    APP.with(|a| *a.borrow_mut() = Some(app));
    Ok(())
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

fn modified(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

impl App {
    fn label(&self) -> String {
        sample::panel_label(&self.config, &self.readings, icons::in_use(&self.config.panel))
    }

    fn machine(&self) -> Machine {
        MACHINE.get()
    }

    fn restart_tick(&self) {
        let g = &self.config.general;
        let secs = if self.window.is_some() { g.window_refresh_secs } else { g.refresh_secs };
        let every = Duration::from_secs_f64(secs);
        self.tick.start(TimerMode::Repeated, every, || {
            with(App::on_tick);
        });
    }

    fn on_tick(&mut self) {
        self.reload_if_changed();
        self.ending.retain(|id, _| processes::is_running(*id));
        self.measure();
        self.update_tray();
        self.check_alerts();
        self.check_problems();
        self.step_actions();
        let due = self
            .limits_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(self.config.limits.reapply_secs));
        if due {
            self.sync_limits();
        }
        self.look_for_update();
        self.show_silence();
        match self.seen_tab() {
            Some(0) => self.load_services(60),
            Some(8) => self.load_services(10),
            Some(9) => self.follow_logs(),
            _ => {}
        }
        self.show_live();
    }

    fn reload_if_changed(&mut self) {
        let now = modified(&self.path);
        if now == self.changed_at {
            return;
        }
        self.changed_at = now;
        match std::fs::read_to_string(&self.path).map_err(|e| e.to_string()).and_then(|t| Config::parse(&t)) {
            Ok(c) if c != self.config => {
                self.config = c;
                self.after_change();
                self.say(&tr("Settings file loaded."), false);
            }
            Ok(_) => {}
            Err(e) => self.say(&trf("Settings file not used: {}", &[first_line(&e)]), true),
        }
    }

    fn measure(&mut self) {
        let metrics = &self.config.metrics.0;
        self.readings = self.sampler.read(metrics);
        MACHINE.set(Machine { cores: self.sampler.cores, memory: self.sampler.mem_total, swap: self.sampler.swap_total });
        self.history.resize_with(metrics.len(), VecDeque::new);
        for (h, r) in self.history.iter_mut().zip(&self.readings) {
            h.push_back(r.percent as f32);
            while h.len() > self.config.general.history_points {
                h.pop_front();
            }
        }
        self.times.push_back(crate::history::now());
        while self.times.len() > self.config.general.history_points {
            self.times.pop_front();
        }
        // Looking at every app costs the most, so only when somebody needs the answer. Processor
        // use needs two looks, that is why a coming processor warning starts early.
        let warning = metrics.iter().zip(&self.alerts).any(|(m, a)| m.kind == Kind::Cpu && m.alert && a.is_pending());
        if warning || self.seen_tab() == Some(0) {
            self.apps = self.app_sampler.read(&self.config.general.app_names);
        }
        if self.seen_tab() == Some(6) {
            self.read_processes();
        }
        self.measure_vitals();
        if self.tidied.elapsed() > Duration::from_secs(60) {
            self.tidied = Instant::now();
            self.job(crate::memory::give_back_caches);
        }
    }

    /// Page that is open now.
    fn tab(&self) -> Option<i32> {
        self.window.as_ref().map(Dashboard::get_tab)
    }

    /// The same, but nothing while the window is minimized: then nobody sees the numbers.
    fn seen_tab(&self) -> Option<i32> {
        self.tab().filter(|_| self.window.as_ref().is_some_and(|w| !w.window().is_minimized()))
    }

    // ---- taskbar ----

    fn tray_state(&self) -> Tray {
        let c = &self.config;
        let pairs = || c.metrics.0.iter().zip(&self.readings);
        let first = pairs().find(|(m, _)| m.in_panel).filter(|_| icons::in_use(&c.panel));
        let nothing = c.metrics.0.iter().all(|m| !m.in_panel);
        // Without any value the item must still be there to be clicked.
        let picture = if nothing { Some((Glyph::Cpu, Level::Ok)) } else { first.and_then(|(m, r)| Some((Glyph::of(m)?, level_of(r, m)))) };
        Tray {
            label: self.label(),
            // Steps of 5: a new picture for every percent is work for GNOME that nobody can see.
            bars: if picture.is_some() {
                vec![]
            } else {
                pairs()
                    .filter(|(m, _)| m.in_panel)
                    .map(|(m, r)| ((r.percent / 5.0).round() * 5.0, level_of(r, m)))
                    .collect()
            },
            picture,
            toggle_text: match c.panel.format {
                Format::Percent => tr("Show used / maximum"),
                Format::Value => tr("Show percentage"),
            },
            silent: self.silent_text(),
            silences: self.silences(),
            values: c.metrics.0.iter().map(|m| (tr(&m.name), m.in_panel)).collect(),
            interval: c.general.refresh_secs,
            intervals: c.general.interval_choices.clone(),
            vietnamese: i18n::active(),
            double_click: c.panel.double_click,
            middle_click: c.panel.middle_click,
            scroll: c.panel.scroll,
        }
    }

    /// Usage goes up and down by a percent all the time. Every new text is work for the desktop, several times more than
    /// the measurement itself, so tiny changes wait a little.
    fn is_small_change(&self) -> bool {
        let (at, old) = &self.tray_values;
        at.elapsed() < Duration::from_secs(15) && old.len() == self.readings.len() && {
            let mut all = self.config.metrics.0.iter().zip(old.iter().zip(&self.readings));
            all.all(|(m, (a, b))| !m.in_panel || is_near(m, a, b))
        }
    }

    fn update_tray(&mut self) {
        let new = self.tray_state();
        if self.tray_shown.as_ref().is_some_and(|old| *old == new || (self.is_small_change() && old.same_besides_text(&new))) {
            return;
        }
        self.tray_values = (Instant::now(), self.readings.clone());
        if let Some(t) = &self.tray {
            let n = new.clone();
            t.update(move |t| *t = n);
        }
        self.tray_shown = Some(new);
    }

    fn choose_format(&mut self, f: Option<Format>) {
        self.config.panel.format = f.unwrap_or(match self.config.panel.format {
            Format::Percent => Format::Value,
            Format::Value => Format::Percent,
        });
        self.save();
        self.tray_values.1.clear();
        self.update_tray();
        self.show_live();
    }

    fn metric_panel(&mut self, i: usize, on: bool) {
        let Some(m) = self.config.metrics.0.get_mut(i) else { return };
        m.in_panel = on;
        self.save();
        self.update_tray();
        self.show_live();
    }

    /// Changes places with the neighbour, in the taskbar and everywhere else.
    fn metric_move(&mut self, i: usize, up: bool) {
        let n = self.config.metrics.0.len();
        let Some(j) = (if up { i.checked_sub(1) } else { Some(i + 1) }).filter(|j| i < n && *j < n) else { return };
        self.config.metrics.0.swap(i, j);
        // What was measured moves along.
        if [self.readings.len(), self.history.len()] == [n, n] {
            self.readings.swap(i, j);
            self.history.swap(i, j);
        }
        self.alerts.resize_with(n, Default::default);
        self.alerts.swap(i, j);
        self.swap_warnings(i, j);
        self.save();
        self.update_tray();
        self.show_live();
    }

    // ---- limits ----

    fn job(&self, f: impl FnOnce() + Send + 'static) {
        let _ = self.worker.send(Box::new(f));
    }

    fn sync_limits(&mut self) {
        self.limits_at = Some(Instant::now());
        let (l, m, applied) = (self.config.limits.clone(), self.machine(), self.applied.clone());
        self.job(move || {
            let mut applied = applied.lock().unwrap();
            if applied.0.is_empty() && l.rules.iter().all(|r| !r.enabled) {
                return;
            }
            let running = units::user_units();
            let want = limits::plan(&l, &m, &running);
            if let Some(e) = limits::sync(&mut applied, want, &running).into_iter().next() {
                post(move |a| a.say(&trf("Limit not set: {}", &[&e]), true));
            }
        });
    }

    fn rule_now(&self) -> Vec<SharedString> {
        let running = units::user_units();
        let m = self.machine();
        self.config
            .limits
            .rules
            .iter()
            .map(|r| {
                let found: Vec<u64> = running.iter().filter(|u| units::matches(r, &u.name)).map(|u| units::memory(&u.dir)).collect();
                if found.is_empty() {
                    return if r.enabled { tr("On. Not running now; the limit starts with the app.").into() } else { tr("Not running now.").into() };
                }
                let total = sample::size(found.iter().sum::<u64>() as f64);
                let most = *found.iter().max().unwrap_or(&0) as f64 / m.memory.max(1) as f64 * 100.0;
                let mut t = trf("Using {} of memory now.", &[&total]);
                if r.enabled && r.memory_hard < 100 && most >= r.memory_hard as f64 * 0.95 {
                    t += &tr(" This is over \"never above\": that limit waits until usage drops, so nothing is closed now.");
                } else if r.enabled && r.memory_soft < 100 && most >= r.memory_soft as f64 {
                    t += &tr(" This is over \"slow down at\": the app is slowed down.");
                } else if r.enabled && found.len() > 1 {
                    t += &trf(" The limit counts for each of the {} running parts.", &[&found.len().to_string()]);
                }
                t.into()
            })
            .collect()
    }

    fn rule_set(&mut self, i: usize, field: &str, v: f32) -> f32 {
        let Some(r) = self.config.limits.rules.get_mut(i) else { return v };
        let v = v.max(0.0) as u32;
        match field {
            "cpu" => r.cpu = v,
            // The two memory limits push each other, so the hard one is never lower.
            "soft" => {
                r.memory_soft = v;
                r.memory_hard = r.memory_hard.max(v);
            }
            "hard" => {
                r.memory_hard = v;
                r.memory_soft = r.memory_soft.min(v);
            }
            "swap" => r.swap = v,
            _ => r.priority = v,
        }
        r.fix();
        let got = match field {
            "cpu" => r.cpu,
            "soft" => r.memory_soft,
            "hard" => r.memory_hard,
            "swap" => r.swap,
            _ => r.priority,
        };
        self.save();
        self.sync_limits();
        post(App::show_rules);
        got as f32
    }

    // ---- window ----

    fn say(&mut self, text: &str, bad: bool) {
        if bad {
            eprintln!("resguard: {text}");
        }
        if let Some(w) = &self.window {
            w.set_message(text.into());
            w.set_message_bad(bad);
            self.message_timer.start(TimerMode::SingleShot, Duration::from_secs(if bad { 12 } else { 5 }), || {
                with(|a| {
                    if let Some(w) = &a.window {
                        w.set_message("".into());
                    }
                });
            });
        }
    }

    fn save(&mut self) {
        self.config.fix();
        if let Err(e) = self.config.save(&self.path) {
            self.say(&trf("Settings not saved: {}", &[&e]), true);
        }
        self.changed_at = modified(&self.path);
    }

    /// After a new config was loaded.
    fn after_change(&mut self) {
        i18n::select(&self.config.general.language);
        self.history.clear();
        self.times.clear();
        self.alerts.clear();
        self.forget_scan();
        self.restart_tick();
        self.measure();
        self.update_tray();
        self.sync_limits();
        self.show_all();
        if self.tab() == Some(4) {
            self.open_cleanup();
        }
    }

    /// 70 to 75 are the parts of the Performance page.
    fn open(&mut self, tab: i32) {
        let part = (70..76).contains(&tab).then_some(tab - 70);
        let tab = if part.is_some() { 7 } else { tab };
        if self.window.is_none() {
            let w = match Dashboard::new() {
                Ok(w) => w,
                Err(e) => return eprintln!("resguard: window: {e}"),
            };
            let g = &self.config.general;
            w.window().set_size(slint::LogicalSize::new(g.window_width, g.window_height));
            w.window().on_close_requested(|| {
                post(App::window_closed);
                slint::CloseRequestResponse::HideWindow
            });
            connect(&w);
            w.set_version(crate::VERSION.into());
            self.window = Some(w);
            self.show_orders();
            i18n::select(&self.config.general.language);
            self.restart_tick();
            self.load_system();
            self.show_all();
        }
        self.close_question();
        if let (Some(w), Some(part)) = (&self.window, part) {
            w.global::<Live>().set_part(part);
            self.performance.part = part;
        }
        if let Some(w) = &self.window {
            // 3 was a page of its own before it became a part of the settings.
            w.set_settings_tab(match tab { 3 => 1, 11 => 2, _ => 0 });
            w.set_tab(if matches!(tab, 3 | 11) { 5 } else { tab });
            if let Err(e) = w.show() {
                eprintln!("resguard: window: {e}");
            }
            w.window().with_winit_window(|w| w.focus_window());
        }
        self.tab_opened(tab);
    }

    fn window_closed(&mut self) {
        self.window = None;
        self.performance.forget_rows();
        self.forget_scan();
        // The parts of the window are freed a moment later.
        Timer::single_shot(Duration::from_secs(1), crate::memory::trim);
        self.apps = vec![];
        self.processes = vec![];
        self.process_sampler = ProcessSampler::default();
        self.process_filter.clear();
        self.opened = process_page::Opened::default();
        self.logs = logs_page::Logs::default();
        self.docker = docker_page::Docker::default();
        self.security = security_page::Security::default();
        self.close_question();
        self.restart_tick();
    }

    /// The Ubuntu font has no complete set of Vietnamese letters.
    fn font(&self) -> SharedString {
        match self.config.general.font.as_str() {
            "" if i18n::active() => "Noto Sans",
            "" => "Ubuntu Sans",
            f => f,
        }
        .into()
    }

    fn tab_opened(&mut self, tab: i32) {
        match tab {
            0 => {
                self.apps = self.app_sampler.read(&self.config.general.app_names);
                self.load_services(60);
            }
            2 => self.show_events(),
            6 => {
                self.opened = self.opened.back_to_list();
                self.read_processes();
            }
            7 => {
                self.open_performance();
                self.read_processes();
            }
            8 => {
                self.show_services();
                self.load_services(5);
            }
            9 => self.open_logs(),
            10 => {
                self.show_events();
                self.step_actions();
            }
            12 => self.load_docker(false),
            13 => self.open_security(),
            14 => self.open_diagnosis(),
            3 => {
                self.load_system();
                self.show_system();
            }
            4 => {
                self.open_cleanup();
                self.show_folders();
                self.show_usage();
                self.show_duplicates();
            }
            _ => {}
        }
        self.show_live();
    }

    /// Values that change all the time.
    fn show_live(&mut self) {
        if self.window.as_ref().is_some_and(|w| w.window().is_minimized()) {
            return;
        }
        match self.tab() {
            Some(6) => self.show_process(),
            Some(7) => self.show_performance(),
            Some(12) => self.load_docker(false),
            _ => {}
        }
        let blank = self.config.general.history_points.saturating_sub(self.times.len());
        let times: Vec<i64> = std::iter::repeat_n(0, blank).chain(self.times.iter().copied()).collect();
        let Some(w) = &self.window else { return };
        let c = &self.config;
        w.set_as_value(c.panel.format == Format::Value);
        let mut worst = (Level::Ok, tr("Everything is fine. There is enough room for more apps."));
        let mut views = vec![];
        for (i, ((m, r), h)) in c.metrics.0.iter().zip(&self.readings).zip(&self.history).enumerate() {
            let l = level_of(r, m);
            if l > worst.0 {
                worst = (l, format!("{}: {}.", heading(m, l), sample::value_text(m.kind, r)));
            }
            let blank = c.general.history_points.saturating_sub(h.len());
            let values: Vec<f32> = std::iter::repeat_n(charts::GAP, blank).chain(h.iter().copied()).collect();
            let points = charts::Points { times: times.clone(), names: vec![tr(&m.name)], values: vec![values.clone()] };
            charts::keep(100 + i as i32, points, charts::Unit::Percent);
            views.push(MetricView {
                name: tr(&m.name).into(),
                label: tr(&m.label).into(),
                percent: r.percent as f32,
                percent_text: sample::main_text(m.kind, r).into(),
                value_text: sample::value_text(m.kind, r).into(),
                level: l as i32,
                level_text: match l { Level::Ok => tr("OK"), Level::Warn => tr("High"), Level::Critical => tr("Critical") }.into(),
                warn: m.warn as f32,
                critical: m.critical as f32,
                in_panel: m.in_panel,
                in_overview: m.in_overview,
                alert: m.alert,
                network: m.kind.is_network(),
                speed: m.speed as i32,
                line: (r.max / crate::network::MBIT) as f32,
                line_known: !r.guess,
                history: model(values),
            });
        }
        update_model(&w.get_metrics(), views, |m| w.set_metrics(m));
        w.set_history_from(self.times.front().map(|t| crate::history::clock(*t)).unwrap_or_default().into());
        w.set_summary(worst.1.into());
        w.set_summary_level(worst.0 as i32);
        let most = self.apps.first().map(|a| a.memory).unwrap_or(1).max(1) as f32;
        let order = self.orders.apps;
        let mut apps: Vec<&RunningApp> = self.apps.iter().collect();
        apps.sort_by(|a, b| match order.column {
            Column::Name => order.texts(&a.name, &b.name),
            Column::Duration => order.numbers(a.age_secs, b.age_secs),
            Column::Processor => order.numbers(Some(a.cores), Some(b.cores)),
            Column::Memory | Column::Usual => order.numbers(Some(a.memory as f64), Some(b.memory as f64)),
        });
        let apps = apps
            .into_iter()
            .take(c.general.top_apps)
            .map(|a| AppView {
                name: shown_name(a).into(),
                memory: sample::size(a.memory as f64).into(),
                duration: a.age_secs.map(short_duration).unwrap_or_default().into(),
                cpu: format!("{:.0}%", a.cores / self.sampler.cores * 100.0).into(),
                share: a.memory as f32 / most * 100.0,
                closable: closable(a),
            })
            .collect();
        update_model(&w.get_apps(), apps, |m| w.set_apps(m));
        match w.get_tab() {
            0 => self.show_computer(w),
            1 => w.set_rule_now(model(self.rule_now())),
            6 => self.show_processes(w),
            10 => self.show_actions(),
            _ => {}
        }
    }

    // ---- processes ----

    fn read_processes(&mut self) {
        self.processes = self.process_sampler.read(&self.config.processes, self.sampler.mem_total, self.opened.all_users);
        for p in self.processes.iter_mut().filter(|p| !p.protected && self.performance.growth.is_growing(p.id)) {
            p.reason = Some(Reason::Growing);
        }
        // When something runs out, always name the ones that would help the most.
        let high = |kinds: &[Kind]| {
            let mut all = self.config.metrics.0.iter().zip(&self.readings);
            all.any(|(m, r)| kinds.contains(&m.kind) && level_of(r, m) > Level::Ok)
        };
        let (memory, cpu) = (high(&[Kind::Memory, Kind::Swap]), high(&[Kind::Cpu]));
        let top = self.config.processes.suggest_top;
        if memory {
            processes::suggest_top(&mut self.processes, top, Reason::Memory, |p| p.memory as f64);
        }
        if cpu {
            processes::suggest_top(&mut self.processes, top, Reason::BusyNow, |p| p.cores);
        }
    }

    fn show_processes(&self, w: &Dashboard) {
        let rows = self.config.processes.rows + self.opened.more;
        let order = self.orders.processes;
        let mut list: Vec<&Process> = self.processes.iter().collect();
        // Each full name is a file of the kernel: read once, and only for this order.
        let named = self.processes.iter().filter(|_| order.column == Column::Name);
        let names: HashMap<_, _> = named.map(|p| (p.id, processes::full_name(p))).collect();
        list.sort_by(|a, b| {
            let by = match order.column {
                Column::Name => order.texts(&names[&a.id], &names[&b.id]),
                Column::Duration => order.numbers(Some(a.age_secs), Some(b.age_secs)),
                Column::Processor => order.numbers(Some(a.cores), Some(b.cores)),
                Column::Memory | Column::Usual => order.numbers(Some(a.memory as f64), Some(b.memory as f64)),
            };
            by.then(b.memory.cmp(&a.memory))
        });
        // A process that was asked to end stays on top until it is gone.
        let suggested = list
            .iter()
            .filter(|p| p.reason.is_some() || self.ending.contains_key(&p.id))
            .take(rows)
            .map(|p| self.process_view(p, 0))
            .collect();
        let find = self.process_filter.to_lowercase();
        list.retain(|p| find.is_empty() || processes::full_name(p).to_lowercase().contains(&find) || p.id.pid.to_string() == find);
        let count = list.len();
        let order = if self.opened.tree { processes::tree(&list) } else { list.into_iter().map(|p| (p, 0)).collect() };
        let all = order.into_iter().take(rows).map(|(p, depth)| self.process_view(p, depth)).collect();
        let live = w.global::<Live>();
        live.set_process_more(count > rows);
        live.set_process_count(self.process_count().into());
        live.set_process_scope(self.opened.all_users as i32);
        live.set_process_tree(self.opened.tree as i32);
        update_model(&w.get_suggested(), suggested, |m| w.set_suggested(m));
        update_model(&w.get_processes(), all, |m| w.set_processes(m));
    }

    fn process_view(&self, p: &Process, depth: usize) -> ProcessView {
        let app = if p.mine {
            processes::part_of(p.id.pid, &self.config.general.app_names).unwrap_or_default()
        } else {
            processes::user_name(p.uid)
        };
        let force_after = Duration::from_secs(self.config.processes.force_after_secs);
        ProcessView {
            pid: p.id.pid,
            name: processes::full_name(p).into(),
            detail: format!("{}, PID {}", tr(&app), p.id.pid).into(),
            duration: short_duration(p.age_secs).into(),
            memory: sample::size(p.memory as f64).into(),
            cpu: format!("{:.0}%", p.cores / self.sampler.cores * 100.0).into(),
            reason: match p.reason {
                Some(Reason::Memory) => tr("Uses a lot of memory"),
                Some(Reason::Busy) => tr("Has kept the processor busy for a long time"),
                Some(Reason::BusyNow) => tr("Uses the processor the most now"),
                Some(Reason::Growing) => tr("Its memory only keeps growing, maybe a leak"),
                Some(Reason::Leftover) => tr("Still running although its terminal command has ended"),
                None => String::new(),
            }
            .into(),
            state: match self.ending.get(&p.id) {
                Some(t) if t.elapsed() >= force_after => 2,
                Some(_) => 1,
                None => 0,
            },
            protected: p.protected,
            depth: depth as i32,
        }
    }

    fn end_process(&mut self, pid: i32, force: bool) {
        let Some(p) = self.processes.iter().find(|p| p.id.pid == pid && !p.protected) else { return };
        let (id, name) = (p.id, processes::full_name(p));
        match processes::end(id, force) {
            Ok(()) => {
                self.ending.insert(id, Instant::now());
                let done = if force { trf("Forced to end: {}", &[&name]) } else { trf("Asked to end: {}", &[&name]) };
                self.record(What::Action, done, String::new(), None);
                Timer::single_shot(Duration::from_millis(500), move || {
                    with(|a| a.check_ended(id, &name));
                });
                let wait = Duration::from_secs(self.config.processes.force_after_secs) + Duration::from_millis(100);
                Timer::single_shot(wait, || {
                    with(|a| a.show_live());
                });
            }
            Err(e) => self.say(&trf("{} was not ended: {}", &[&name, &e]), true),
        }
        self.show_live();
    }

    fn check_ended(&mut self, id: Id, name: &str) {
        if !processes::is_running(id) {
            self.processes.retain(|p| p.id != id);
            self.say(&trf("{} has ended.", &[name]), false);
        }
        self.ending.retain(|id, _| processes::is_running(*id));
        self.show_live();
    }

    fn show_rules(&mut self) {
        let Some(w) = &self.window else { return };
        let rules = self
            .config
            .limits
            .rules
            .iter()
            .map(|r| RuleView {
                name: tr(&r.name).into(),
                help: tr(&r.help).into(),
                enabled: r.enabled,
                cpu: r.cpu as f32,
                soft: r.memory_soft as f32,
                hard: r.memory_hard as f32,
                swap: r.swap as f32,
                priority: r.priority as f32,
            })
            .collect();
        update_model(&w.get_rules(), rules, |m| w.set_rules(m));
    }

    fn show_all(&mut self) {
        self.show_rules();
        self.show_system();
        self.show_cleanup();
        let Some(w) = &self.window else { return };
        let (c, a) = (&self.config, &self.config.alerts);
        w.set_dark(c.general.theme != "light");
        w.set_collapsed(c.general.sidebar_collapsed);
        self.show_update();
        self.show_actions();
        let live = w.global::<Live>();
        live.set_history_on(c.history.enabled);
        live.set_history_days(c.history.keep_days as i32);
        w.set_presets(model(c.limits.presets.iter().map(|p| tr(&p.name).into()).collect()));
        w.set_refresh_secs(c.general.refresh_secs.round().max(1.0) as i32);
        w.set_window_refresh_secs(c.general.window_refresh_secs.round().max(1.0) as i32);
        w.set_language(match c.general.language.as_str() { "en" => 1, "vi" => 2, _ => 0 });
        w.set_font(self.font());
        w.set_hold(a.hold_secs as i32);
        w.set_repeat(a.repeat_minutes as i32);
        w.set_visible_secs(a.visible_secs as i32);
        w.set_snooze(a.snooze_minutes as i32);
        self.show_silence();
        w.set_corner(CORNERS.iter().position(|x| *x == a.corner).unwrap_or(0) as i32);
        w.set_login_needed(!icons::font_ready());
        w.set_labels((c.panel.labels == Labels::Text) as i32);
        w.set_click(if c.panel.click == Gesture::Open { 1 } else { 0 });
        w.set_alerts_on(a.enabled);
        w.set_tooltip_on(a.tooltip);
        w.set_notification_on(a.notification);
        let k = &c.checks;
        live.set_check_disk(k.disk_health);
        live.set_check_services(k.failed_services);
        live.set_check_heat(k.temperature);
        live.set_heat_limit(k.temperature_limit as i32);
        live.set_check_certificates(k.certificates);
        live.set_certificate_days(k.certificate_days as i32);
        live.set_certificate_list(k.certificate_list.join(", ").into());
        w.set_keep_limits(c.limits.keep_on_exit);
        w.set_autostart(units::run("systemctl", &["--user", "is-enabled", SERVICE]).is_ok());
        w.set_config_path(self.path.display().to_string().into());
        self.show_live();
    }

    fn option(&mut self, name: &str, v: i32) {
        let on = v != 0;
        let n = v.max(0) as u64;
        let c = &mut self.config;
        match name {
            "alerts" => c.alerts.enabled = on,
            "tooltip" => c.alerts.tooltip = on,
            "notification" => c.alerts.notification = on,
            "hold" => c.alerts.hold_secs = n,
            "repeat" => c.alerts.repeat_minutes = n,
            "visible" => c.alerts.visible_secs = n,
            "snooze" => c.alerts.snooze_minutes = n,
            "silence" => {
                let minutes = if on { self.silences().get(v as usize - 1).copied().unwrap_or(0) } else { 0 };
                return self.silence(minutes);
            }
            "corner" => c.alerts.corner = CORNERS[(v as usize).min(3)].into(),
            "click" => c.panel.click = if on { Gesture::Open } else { Gesture::Toggle },
            "labels" => c.panel.labels = if on { Labels::Text } else { Labels::Icons },
            "check-updates" => c.general.check_updates = on,
            "sidebar" => c.general.sidebar_collapsed = on,
            "theme" => c.general.theme = if on { "light" } else { "dark" }.into(),
            "refresh" => c.general.refresh_secs = v as f64,
            "window-refresh" => c.general.window_refresh_secs = v as f64,
            "language" => {
                c.general.language = ["auto", "en", "vi"][(v as usize).min(2)].into();
                i18n::select(&c.general.language);
            }
            "keep-limits" => c.limits.keep_on_exit = on,
            "countdown" => c.actions.countdown_secs = n,
            "check-disk" => c.checks.disk_health = on,
            "check-services" => c.checks.failed_services = on,
            "check-heat" => c.checks.temperature = on,
            "heat-limit" => c.checks.temperature_limit = v as f64,
            "check-certificates" => c.checks.certificates = on,
            "certificate-days" => c.checks.certificate_days = n as u32,
            "rest" => c.actions.rest_secs = n,
            "history" => c.history.enabled = on,
            "history-days" => c.history.keep_days = n as u32,
            n if n.starts_with("overview-") => {
                let Some(m) = n[9..].parse::<usize>().ok().and_then(|i| c.metrics.0.get_mut(i)) else { return };
                m.in_overview = on;
            }
            "autostart" => {
                let verb = if on { "enable" } else { "disable" };
                if let Err(e) = units::run("systemctl", &["--user", verb, SERVICE]) {
                    self.say(&trf("Start at login not changed: {}", &[first_line(&e)]), true);
                }
            }
            _ => return,
        }
        self.save();
        self.restart_tick();
        self.update_tray();
        self.show_all();
        if name == "labels" && !on && !icons::font_ready() {
            self.say(&tr("Saved. Log out of Ubuntu and in again to see the symbols."), false);
        }
    }

    // ---- Ubuntu settings ----

    fn load_system(&mut self) {
        self.system_now = self.config.system.settings.iter().map(system::current).collect();
    }

    fn system_script(&self) -> Result<String, String> {
        system::script(&self.config.system.settings, &self.system_new)
    }

    fn show_system(&mut self) {
        let Some(w) = &self.window else { return };
        let views = self
            .config
            .system
            .settings
            .iter()
            .zip(&self.system_now)
            .map(|(s, now)| SettingView {
                name: tr(&s.name).into(),
                help: tr(&s.help).into(),
                unit: s.unit.as_str().into(),
                current: match now {
                    Some(v) => format!("{v} {}", s.unit).trim().into(),
                    None => tr("Ubuntu decides").into(),
                },
                value: *self.system_new.get(&system::id(s)).or(now.as_ref()).unwrap_or(&s.recommended) as i32,
                recommended: s.recommended as i32,
                minimum: s.min as i32,
                maximum: s.max as i32,
            })
            .collect();
        update_model(&w.get_settings(), views, |m| w.set_settings(m));
        w.set_system_preview(self.system_script().unwrap_or_default().into());
        w.set_system_installed(system::installed());
    }

    fn system_value(&mut self, i: usize, v: i64) {
        let Some(s) = self.config.system.settings.get(i) else { return };
        if self.system_now.get(i).copied().flatten() == Some(v) {
            self.system_new.remove(&system::id(s));
        } else {
            self.system_new.insert(system::id(s), v);
        }
        post(App::show_system);
    }

    fn system_run(&mut self, undo: bool) {
        let script = if undo {
            system::undo_script(&system::load_previous())
        } else {
            match self.system_script() {
                Ok(s) => {
                    system::remember_previous(&self.config.system.settings);
                    s
                }
                Err(e) => return self.say(&e, true),
            }
        };
        if let Some(w) = &self.window {
            w.set_system_busy(true);
        }
        // Own thread: the password question may stay open for a long time.
        std::thread::spawn(move || {
            let result = system::run_as_admin(&script);
            post(move |a| {
                if let Some(w) = &a.window {
                    w.set_system_busy(false);
                }
                match result {
                    Ok(()) => {
                        if undo {
                            system::forget_previous();
                        }
                        a.system_new.clear();
                        a.load_system();
                        let done = if undo { tr("Ubuntu settings restored.") } else { tr("Ubuntu settings changed.") };
                        a.say(&done, false);
                        a.record(What::Action, done, String::new(), None);
                    }
                    Err(e) => a.say(first_line(&e), true),
                }
                a.show_system();
            });
        });
    }

    fn close_app(&mut self, name: &str) {
        let Some(app) = self.apps.iter().find(|a| closable(a) && shown_name(a) == name).cloned() else { return };
        let label = shown_name(&app);
        self.say(&trf("Closing {}…", &[&label]), false);
        self.job(move || {
            let mut args = vec!["--user", "stop", "--"];
            args.extend(app.units.iter().map(String::as_str));
            let result = units::run("systemctl", &args);
            post(move |a| match result {
                Ok(_) => {
                    let done = trf("{} is closed.", &[&label]);
                    a.say(&done, false);
                    a.record(What::Action, done, String::new(), None);
                }
                Err(e) => a.say(&format!("{label}: {}", first_line(&e)), true),
            });
        });
    }
}

/// Text next to a slider on the Limits page.
fn rule_text(field: &str, v: f32) -> String {
    let m = MACHINE.get();
    let part = |total: f64| total * v as f64 / 100.0;
    match field {
        "priority" => {
            let word = if v > 100.0 { tr("Higher") } else if v < 100.0 { tr("Lower") } else { tr("Normal") };
            format!("{word} ({v:.0})")
        }
        _ if v >= 100.0 => tr("No limit"),
        "cpu" => format!("{v:.0}%  ({})", trf("{} cores", &[&format!("{:.1}", part(m.cores))])),
        "swap" => format!("{v:.0}%  ({})", sample::size(part(m.swap as f64))),
        _ => format!("{v:.0}%  ({})", sample::size(part(m.memory as f64))),
    }
}

fn shown_name(a: &RunningApp) -> String {
    match a.units.len() {
        _ if !a.user => trf("{} (system)", &[&a.name]),
        n if n > 1 && a.name.starts_with("Terminal") => trf("{} ({} tabs)", &[&a.name, &n.to_string()]),
        _ => a.name.clone(),
    }
}

pub fn duration(secs: f64) -> String {
    let m = (secs / 60.0) as u64;
    match m {
        0 => tr("less than a minute"),
        1..60 => trf("{} min", &[&m.to_string()]),
        60..1440 => trf("{} h {} min", &[&(m / 60).to_string(), &(m % 60).to_string()]),
        _ => trf("{} d {} h", &[&(m / 1440).to_string(), &(m / 60 % 24).to_string()]),
    }
}

/// For a narrow column.
fn short_duration(secs: f64) -> String {
    if secs < 60.0 { tr("< 1 min") } else { duration(secs) }
}

/// Only apps started by the user; closing a desktop service would end the session.
fn closable(a: &RunningApp) -> bool {
    a.user && a.units.iter().all(|u| u.ends_with(".scope") && u != "init.scope")
}

/// No difference that is worth drawing the taskbar again right away.
fn is_near(m: &Metric, a: &Reading, b: &Reading) -> bool {
    let same = if m.kind.is_network() {
        // Some background traffic is always there, and a download is never perfectly steady.
        a.used.max(b.used) < 100.0 * 1024.0 || (a.used - b.used).abs() < 0.2 * a.used.max(b.used)
    } else {
        (a.percent - b.percent).abs() < 2.0
    };
    same && level_of(a, m) == level_of(b, m)
}

fn heading(m: &Metric, l: Level) -> String {
    let critical = l == Level::Critical;
    match m.kind {
        Kind::Cpu if critical => trf("{} is at its limit", &[&tr(&m.name)]),
        Kind::Cpu => trf("{} is very busy", &[&tr(&m.name)]),
        Kind::Download | Kind::Upload if critical => trf("{} uses the whole connection", &[&tr(&m.name)]),
        Kind::Download | Kind::Upload => trf("{} uses most of the connection", &[&tr(&m.name)]),
        Kind::Io if critical => tr("The disk is too slow for the current work"),
        Kind::Io => tr("Programs are waiting for the disk"),
        _ if critical => trf("{} is almost full", &[&tr(&m.name)]),
        _ => trf("{} is getting full", &[&tr(&m.name)]),
    }
}

/// Changes only the rows that differ, so open controls keep their state.
fn update_model<T: Clone + PartialEq + 'static>(old: &ModelRc<T>, new: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    use slint::Model;
    if old.row_count() != new.len() || new.is_empty() {
        return set(model(new));
    }
    for (i, v) in new.into_iter().enumerate() {
        if old.row_data(i).as_ref() != Some(&v) {
            old.set_row_data(i, v);
        }
    }
}

/// Connects the buttons of the window.
fn connect(w: &Dashboard) {
    about::connect(w);
    cleaning::connect(w);
    performance::connect(w);
    process_page::connect(w);
    services_page::connect(w);
    logs_page::connect(w);
    disk_page::connect(w);
    duplicates_page::connect(w);
    docker_page::connect(w);
    security_page::connect(w);
    diagnosis_page::connect(w);
    acting::connect(w);
    actions::connect(w);
    sorting::connect(w);
    let api = w.global::<Api>();
    api.on_choose_format(|i| {
        with(|a| a.choose_format(Some(if i == 0 { Format::Percent } else { Format::Value })));
    });
    api.on_end_process(|pid, force| {
        with(|a| a.end_process(pid, force));
    });
    api.on_find_process(|t| {
        with(|a| {
            a.process_filter = t.trim().into();
            a.show_live();
        });
    });
    api.on_close_app(|n| {
        with(|a| a.close_app(&n));
    });
    api.on_rule_enable(|i, on| {
        with(|a| {
            if let Some(r) = a.config.limits.rules.get_mut(i as usize) {
                r.enabled = on;
                a.save();
                a.sync_limits();
                a.show_rules();
                a.show_live();
            }
        });
    });
    api.on_rule_set(|i, field, v| with(|a| a.rule_set(i as usize, &field, v)).unwrap_or(v));
    api.on_rule_text(|field, v| rule_text(&field, v).into());
    api.on_preset(|k| {
        with(|a| {
            let Some(p) = a.config.limits.presets.get(k as usize).cloned() else { return };
            if let Some(r) = a.config.limits.rules.first_mut() {
                (r.cpu, r.memory_soft, r.memory_hard, r.swap) = (p.cpu, p.memory_soft, p.memory_hard, p.swap);
            }
            a.save();
            a.sync_limits();
            a.show_rules();
        });
    });
    api.on_metric_panel(|i, on| {
        with(|a| {
            a.metric_panel(i as usize, on);
        });
    });
    api.on_metric_move(|i, up| {
        // Later: the row with the pressed button changes.
        post(move |a| a.metric_move(i as usize, up));
    });
    api.on_metric_speed(|i, mbit| {
        with(|a| {
            if let Some(m) = a.config.metrics.0.get_mut(i as usize) {
                m.speed = mbit.max(0) as u32;
                a.save();
            }
        });
    });
    api.on_metric_alert(|i, on| {
        with(|a| {
            if let Some(m) = a.config.metrics.0.get_mut(i as usize) {
                m.alert = on;
                a.save();
                a.show_live();
            }
        });
    });
    api.on_metric_level(|i, critical, v| {
        with(|a| {
            let Some(m) = a.config.metrics.0.get_mut(i as usize) else { return v };
            if critical {
                m.critical = v as f64;
                m.warn = m.warn.min(m.critical);
            } else {
                m.warn = v as f64;
                m.critical = m.critical.max(m.warn);
            }
            a.save();
            post(|a| a.show_live());
            v
        })
        .unwrap_or(v)
    });
    api.on_option(|name, v| {
        with(|a| a.option(&name, v));
    });
    api.on_test_warning(test_warning);
    api.on_system_value(|i, v| {
        with(|a| a.system_value(i as usize, v as i64));
    });
    api.on_system_recommended(|| {
        with(|a| {
            for (s, now) in a.config.system.settings.iter().zip(&a.system_now) {
                if *now != Some(s.recommended) {
                    a.system_new.insert(system::id(s), s.recommended);
                }
            }
            a.show_system();
        });
    });
    api.on_system_apply(|| {
        with(|a| a.system_run(false));
    });
    api.on_system_undo(|| {
        with(|a| a.system_run(true));
    });
    api.on_open_config(|| {
        with(|a| {
            about::open_outside(a.path.display().to_string());
        });
    });
    api.on_reset_config(|| {
        with(|a| {
            a.config = Config::default();
            a.save();
            a.after_change();
            a.say(&tr("Defaults restored. All limits are off."), false);
        });
    });
    api.on_tab_opened(|t| {
        post(move |a| a.tab_opened(t)); // later: the window may report this while it is being opened
    });
}

#[cfg(test)]
mod tests {
    //! Clicks through the real window without a screen.
    use super::*;
    use crate::CleanView;
    use i_slint_backend_testing::ElementHandle;
    use std::cell::RefCell as Cell_;

    fn press(w: &Dashboard, label: &str) {
        // The text inside a control carries the same label.
        let e = ElementHandle::find_by_accessible_label(w, label)
            .find(|e| e.accessible_role() != Some(i_slint_backend_testing::AccessibleRole::Text));
        e.unwrap_or_else(|| panic!("no control \"{label}\"")).invoke_accessible_default_action();
    }

    #[test]
    fn controls_call_the_app() {
        i_slint_backend_testing::init_no_event_loop();
        let w = Dashboard::new().unwrap();
        w.window().set_size(slint::LogicalSize::new(1100.0, 3000.0));
        let log = Rc::new(Cell_::new(Vec::<String>::new()));
        let api = w.global::<Api>();
        let l = log.clone();
        api.on_rule_enable(move |i, on| l.borrow_mut().push(format!("enable {i} {on}")));
        let l = log.clone();
        api.on_rule_set(move |i, f, v| {
            l.borrow_mut().push(format!("set {i} {f} {v}"));
            v
        });
        let l = log.clone();
        api.on_preset(move |i| l.borrow_mut().push(format!("preset {i}")));
        let l = log.clone();
        api.on_close_app(move |n| l.borrow_mut().push(format!("close {n}")));
        let l = log.clone();
        api.on_clean_choose(move |i, on| l.borrow_mut().push(format!("choose {i} {on}")));
        let l = log.clone();
        api.on_clean_run(move || l.borrow_mut().push("clean".into()));
        let l = log.clone();
        api.on_system_apply(move || l.borrow_mut().push("apply".into()));
        api.on_rule_text(|f, v| rule_text(&f, v).into());
        w.set_presets(model(vec!["Balanced".into()]));
        let rule = |enabled| RuleView {
            name: "All".into(), help: "".into(), enabled, cpu: 85.0, soft: 75.0, hard: 85.0, swap: 60.0, priority: 100.0,
        };
        w.set_rules(model(vec![rule(false)]));
        w.set_apps(model(vec![AppView {
            name: "Chrome".into(), duration: "5 min".into(), memory: "1 GB".into(), cpu: "1%".into(), share: 50.0, closable: true,
        }]));
        w.set_cleanup(model(vec![CleanView {
            id: 3, name: "Trash".into(), size: "1 GB".into(), enabled: true, ..Default::default()
        }]));
        w.show().unwrap();

        let l = log.clone();
        api.on_sort(move |table, column| l.borrow_mut().push(format!("sort {table} {column}")));
        press(&w, "Sort by Duration");
        assert_eq!(log.take(), ["sort 0 1"]);

        press(&w, "Close");
        assert!(log.borrow().is_empty(), "closing an app needs a second click");
        press(&w, "Really close?");
        assert_eq!(log.take(), ["close Chrome"]);

        press(&w, "Processes");
        let l = log.clone();
        w.global::<Api>().on_end_process(move |pid, force| l.borrow_mut().push(format!("end {pid} {force}")));
        let row = |state, protected| ProcessView {
            pid: 42, name: "x".into(), detail: "".into(), duration: "".into(), memory: "".into(), cpu: "".into(), reason: "".into(), state, protected, depth: 0,
        };
        for (heading, column) in [("Process", 0), ("Duration", 1), ("Memory", 2), ("Processor", 3)] {
            press(&w, &format!("Sort by {heading}"));
            assert_eq!(log.take(), [format!("sort 1 {column}")]);
        }
        press(&w, "Duration");
        assert_eq!(log.take(), ["sort 1 1"], "the buttons above the table do the same");
        w.set_processes(model(vec![row(0, false)]));
        press(&w, "End");
        assert!(log.borrow().is_empty(), "ending a process needs a second click");
        press(&w, "Really end?");
        assert_eq!(log.take(), ["end 42 false"]);
        w.set_processes(model(vec![row(2, false)]));
        press(&w, "Force to end");
        assert_eq!(log.take(), ["end 42 true"]);
        w.set_processes(model(vec![row(0, true)]));
        assert!(ElementHandle::find_by_accessible_label(&w, "End").next().is_none(), "protected processes have no button");

        press(&w, "Limits");
        assert_eq!(w.get_tab(), 1);
        press(&w, "All");
        assert_eq!(log.take(), ["enable 0 true"]);
        w.set_rules(model(vec![rule(true)]));
        press(&w, "Balanced");
        assert_eq!(log.take(), ["preset 0"]);
        let slider = ElementHandle::find_by_accessible_label(&w, "Processor")
            .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Slider))
            .expect("slider");
        slider.set_accessible_value("60");
        assert_eq!(log.take(), ["set 0 cpu 60"]);

        press(&w, "Disk cleanup");
        let l = log.clone();
        w.global::<Api>().on_clean_scan(move || l.borrow_mut().push("scan".into()));
        press(&w, "Scan");
        assert_eq!(log.take(), ["scan"]);
        press(&w, "Clean up chosen");
        assert!(log.borrow().is_empty(), "nothing is chosen");
        press(&w, "Trash");
        assert_eq!(log.take(), ["choose 3 true"]);
        w.global::<Live>().set_clean_chosen("1 chosen".into());
        press(&w, "Clean up chosen");
        assert!(log.borrow().is_empty(), "removing needs a second click");
        press(&w, "Really remove for good?");
        assert_eq!(log.take(), ["clean"]);

        let l = log.clone();
        api.on_option(move |n, v| l.borrow_mut().push(format!("{n} {v}")));
        press(&w, "Collapse sidebar");
        assert_eq!(log.take(), ["sidebar 1"]);
        w.set_collapsed(true);
        press(&w, "Settings");
        assert_eq!(w.get_tab(), 5, "pages keep their names without text");
        press(&w, "Expand sidebar");
        assert_eq!(log.take(), ["sidebar 0"]);

        let l = log.clone();
        api.on_upgrade(move || l.borrow_mut().push("upgrade".into()));
        let upgrade = || ElementHandle::find_by_accessible_label(&w, "Restart to upgrade").next();
        assert!(upgrade().is_none(), "only shown when there is a newer version");
        w.set_upgrade(true);
        press(&w, "Restart to upgrade");
        w.set_collapsed(false);
        press(&w, "Restart to upgrade");
        assert_eq!(log.take(), ["upgrade", "upgrade"], "works in both widths of the sidebar");
        w.set_upgrading(true);
        assert!(upgrade().is_none(), "a second click is not possible");
        press(&w, "System");
        let apply = ElementHandle::find_by_accessible_label(&w, "Apply").next().unwrap();
        apply.invoke_accessible_default_action();
        assert!(log.borrow().is_empty(), "Apply does nothing without a change");
        w.set_system_preview("set -e".into());
        press(&w, "Apply");
        assert_eq!(log.take(), ["apply"]);
    }

    #[test]
    fn new_pages_ask_before_something_is_lost() {
        i_slint_backend_testing::init_no_event_loop();
        let w = Dashboard::new().unwrap();
        w.window().set_size(slint::LogicalSize::new(1100.0, 3000.0));
        made_up_pages(&w);
        let log = Rc::new(Cell_::new(Vec::<String>::new()));
        let (api, live) = (w.global::<Api>(), w.global::<Live>());
        let l = log.clone();
        api.on_service_do(move |v| l.borrow_mut().push(format!("service {v}")));
        let l = log.clone();
        api.on_folders_remove(move || l.borrow_mut().push("remove folders".into()));
        let l = log.clone();
        api.on_folders_choose(move |k, i, on| l.borrow_mut().push(format!("choose {k} {i} {on}")));
        let l = log.clone();
        api.on_events_clear(move || l.borrow_mut().push("clear".into()));
        let l = log.clone();
        api.on_action_enable(move |i, on| l.borrow_mut().push(format!("action {i} {on}")));
        w.show().unwrap();

        press(&w, "Services");
        assert_eq!(w.get_tab(), 8);
        let l = log.clone();
        api.on_sort(move |table, column| l.borrow_mut().push(format!("sort {table} {column}")));
        press(&w, "Sort by Duration");
        assert_eq!(log.take(), ["sort 2 1"]);
        let service = |protected| crate::ServiceView { name: "cron.service".into(), running: true, protected, ..Default::default() };
        live.set_service(service(false));
        live.set_service_open(true);
        press(&w, "Stop");
        assert_eq!(log.take(), ["service stop"], "the question comes from the app");
        let l = log.clone();
        api.on_ask_yes(move || l.borrow_mut().push("yes".into()));
        let l = log.clone();
        api.on_ask_close(move || l.borrow_mut().push("close".into()));
        let l = log.clone();
        api.on_ask_undo(move || l.borrow_mut().push("undo".into()));
        live.set_ask_can_undo(true);
        live.set_ask_state(1);
        press(&w, "Cancel");
        press(&w, "Do it");
        assert_eq!(log.take(), ["close", "yes"]);
        live.set_ask_state(3);
        assert!(ElementHandle::find_by_accessible_label(&w, "Do it").next().is_none(), "only once");
        press(&w, "Undo…");
        assert_eq!(log.take(), ["undo"]);
        live.set_ask_state(0);
        live.set_service(service(true));
        assert!(ElementHandle::find_by_accessible_label(&w, "Stop").next().is_none(), "protected services have no buttons");

        press(&w, "Disk cleanup");
        press(&w, "Developer folders");
        press(&w, "Remove chosen folders");
        assert!(log.borrow().is_empty(), "removing folders needs a second click");
        press(&w, "~/projects/shop/node_modules");
        assert_eq!(log.take().len(), 1);
        assert!(ElementHandle::find_by_accessible_label(&w, "Really remove for good?").next().is_none(), "another choice asks again");
        press(&w, "Remove chosen folders");
        press(&w, "Really remove for good?");
        assert_eq!(log.take(), ["remove folders"]);
        live.set_folders_chosen("".into());
        press(&w, "Remove chosen folders");
        press(&w, "Remove chosen folders");
        assert!(log.borrow().is_empty(), "nothing chosen, nothing removed");

        press(&w, "Duplicate files");
        let l = log.clone();
        api.on_duplicates_choose(move |g, f, on| l.borrow_mut().push(format!("copy {g} {f} {on}")));
        let l = log.clone();
        api.on_duplicates_remove(move || l.borrow_mut().push("trash".into()));
        press(&w, "~/Videos/holiday.mp4");
        press(&w, "Move to the trash…");
        assert_eq!(log.take(), ["copy 0 0 true", "trash"]);

        press(&w, "Docker");
        assert_eq!(w.get_tab(), 12);
        let l = log.clone();
        api.on_container_open(move |id| l.borrow_mut().push(format!("open {id}")));
        let l = log.clone();
        api.on_container_do(move |verb, id| l.borrow_mut().push(format!("{verb} {id}")));
        press(&w, "Details of shop-web");
        assert_eq!(log.take(), ["open shop-web"]);
        live.set_container(crate::ContainerView { id: "7".into(), running: true, ..Default::default() });
        live.set_container_open(true);
        assert!(ElementHandle::find_by_accessible_label(&w, "Remove…").next().is_none(), "a running container is not removed");
        press(&w, "Restart");
        assert_eq!(log.take(), ["restart 7"]);

        press(&w, "Actions");
        let l = log.clone();
        api.on_event_undo(move |n| l.borrow_mut().push(format!("back {n}")));
        press(&w, "Undo…");
        assert_eq!(log.take(), ["back 0"]);
        press(&w, "Automatic");
        press(&w, "One process uses over 50% of the memory for 60 seconds");
        assert_eq!(log.take(), ["action 1 true"]);
        press(&w, "Warnings");
        press(&w, "History");
        press(&w, "Clear the history");
        assert!(log.borrow().is_empty());
        press(&w, "Really clear?");
        assert_eq!(log.take(), ["clear"]);
    }

    #[test]
    fn several_warnings_share_one_window() {
        i_slint_backend_testing::init_no_event_loop();
        let w = crate::Tip::new().unwrap();
        w.window().set_size(slint::LogicalSize::new(420.0, 600.0));
        let note = |title: &str| crate::NoteView { title: title.into(), page_text: "See processes".into(), percent: 85.0, level: 1, ..Default::default() };
        w.set_silences(model(vec!["1 hour".into(), "4 hours".into()]));
        w.set_notes(model(vec![note("Memory"), note("Swap")]));
        let log = Rc::new(Cell_::new(Vec::<String>::new()));
        let l = log.clone();
        w.on_dismiss(move |i| l.borrow_mut().push(format!("close {i}")));
        let l = log.clone();
        w.on_dismiss_all(move || l.borrow_mut().push("close all".into()));
        let l = log.clone();
        w.on_silence(move |i| l.borrow_mut().push(format!("silence {i}")));
        w.show().unwrap();
        let press = |name: &str| ElementHandle::find_by_accessible_label(&w, name).next().unwrap_or_else(|| panic!("{name}")).invoke_accessible_default_action();
        let two = w.get_needed();
        press("Close Swap");
        press("Close all");
        press("Silence…");
        assert!(w.get_in_use(), "does not disappear while somebody chooses");
        press("4 hours");
        assert_eq!(log.take(), ["close 1", "close all", "silence 1"]);
        let height = |notes: Vec<crate::NoteView>, question| {
            let w = crate::Tip::new().unwrap();
            w.set_notes(model(notes));
            w.set_question(question);
            w.show().unwrap();
            w.get_needed()
        };
        assert!(height(vec![note("Memory")], false) < two, "smaller with fewer warnings");
        assert!(height(vec![note("Memory"), note("Swap")], true) > two, "the question before an action fits in as well");
    }

    #[test]
    fn keyboard_reaches_the_buttons() {
        use slint::platform::{Key, WindowEvent};
        i_slint_backend_testing::init_no_event_loop();
        let w = Dashboard::new().unwrap();
        let log = Rc::new(Cell_::new(Vec::<String>::new()));
        let l = log.clone();
        w.global::<Api>().on_option(move |n, v| l.borrow_mut().push(format!("{n} {v}")));
        w.show().unwrap();
        w.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let key = |k: Key| {
            let text = SharedString::from(k);
            w.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            w.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        key(Key::Tab);
        key(Key::Space);
        assert_eq!(log.take(), ["sidebar 1"], "the first button folds the sidebar");
        key(Key::Tab);
        key(Key::Tab);
        key(Key::Return);
        assert_eq!(w.get_tab(), 7, "the second page is Performance");
    }

    /// Pictures for the README, with made-up data so that nobody's processes are published.
    /// Run by `tools/make-screenshots.sh`.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Platform, WindowAdapter};

        struct Offscreen(Rc<MinimalSoftwareWindow>);
        impl Platform for Offscreen {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }

        const SIZE: (u32, u32) = (1040, 740);
        let folder = PathBuf::from(std::env::var_os("SCREENSHOTS").expect("SCREENSHOTS names the folder"));
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Offscreen(screen.clone()))).unwrap();
        MACHINE.set(Machine { cores: 8.0, memory: 16 << 30, swap: 4 << 30 });

        let w = Dashboard::new().unwrap();
        if let Ok(language) = std::env::var("SCREENSHOTS_LANGUAGE") {
            i18n::select(&language);
        }
        connect(&w);
        w.set_version("20261229-1100".into());
        w.set_font("Ubuntu Sans".into());
        w.set_silences(model([30, 60, 120, 240, 480, 1440].map(|m| minutes_text(m).into()).to_vec()));
        w.set_dark(true);
        w.set_summary("Memory is high: 12.5 of 15.6 GB.".into());
        w.set_summary_level(1);
        let metric = |name: &str, percent: f32, value: &str, warn: f32, critical: f32, wave: f32| {
            let level = if percent >= critical { 2 } else { (percent >= warn) as i32 };
            // Ends at the value that is shown.
            let history = (0..60).map(|i| {
                let back = (59 - i) as f32;
                (percent - back * wave / 12.0 + (back * 0.7).sin() * wave).clamp(2.0, 100.0)
            });
            MetricView {
                name: name.into(), label: name.into(), percent, percent_text: format!("{percent:.0}%").into(),
                value_text: value.into(), level, level_text: ["OK", "High", "Critical"][level as usize].into(),
                warn, critical, network: false, speed: 0, line: 0.0, line_known: true, in_panel: true, in_overview: true, alert: true, history: model(history.collect()),
            }
        };
        w.set_metrics(model(vec![
            metric("Processor", 34.0, "2.7 of 8 cores", 85.0, 95.0, 9.0),
            metric("Memory", 80.0, "12.5 of 15.6 GB", 78.0, 90.0, 4.0),
            metric("Disk", 47.0, "220 of 468 GB", 85.0, 95.0, 0.2),
            MetricView { percent_text: "5.2 MB/s".into(), network: true, line: 100.0, alert: false, ..metric("Download", 44.0, "44% of 100 Mbit/s", 90.0, 98.0, 12.0) },
            MetricView { percent_text: "310 KB/s".into(), network: true, line: 100.0, alert: false, ..metric("Upload", 3.0, "3% of 100 Mbit/s", 90.0, 98.0, 2.0) },
        ]));
        let app = |name: &str, duration: &str, memory: &str, cpu: &str, share, closable| AppView {
            name: name.into(), duration: duration.into(), memory: memory.into(), cpu: cpu.into(), share, closable,
        };
        w.set_apps(model(vec![
            app("Google Chrome", "5 h 12 min", "4.2 GB", "12%", 100.0, true),
            app("VS Code", "5 h 4 min", "2.6 GB", "9%", 62.0, true),
            app("GNOME desktop", "9 h 21 min", "640 MB", "3%", 15.0, false),
            app("Terminal windows", "6 h 40 min", "410 MB", "6%", 10.0, true),
            app("Files", "35 min", "120 MB", "0%", 3.0, true),
        ]));
        let process = |pid, name: &str, detail: &str, duration: &str, memory: &str, cpu: &str, reason: &str| ProcessView {
            pid, name: name.into(), detail: format!("{detail}, PID {pid}").into(), duration: duration.into(), memory: memory.into(), cpu: cpu.into(),
            reason: reason.into(), state: 0, protected: name == "gnome-shell", depth: 0,
        };
        let heavy = process(48213, "node server.js", "Terminal windows", "3 h 8 min", "2.1 GB", "4%", "Uses a lot of memory");
        let old = process(39120, "python3 train.py", "Terminal windows", "6 h 31 min", "910 MB", "11%",
            "Still running although its terminal command has ended");
        let plain = |p: &ProcessView| ProcessView { reason: "".into(), ..p.clone() };
        w.set_suggested(model(vec![heavy.clone(), old.clone()]));
        w.set_processes(model(vec![
            plain(&heavy),
            process(5120, "chrome", "Google Chrome", "5 h 12 min", "1.3 GB", "5%", ""),
            process(6044, "code", "VS Code", "5 h 4 min", "980 MB", "3%", ""),
            plain(&old),
            process(2310, "gnome-shell", "GNOME desktop", "9 h 21 min", "420 MB", "3%", ""),
        ]));
        let defaults = Config::default().limits;
        w.set_presets(model(defaults.presets.iter().map(|p| p.name.as_str().into()).collect()));
        w.set_rules(model(defaults.rules.iter().enumerate().map(|(i, r)| RuleView {
            name: r.name.as_str().into(), help: r.help.as_str().into(), enabled: i == 0, cpu: r.cpu as f32,
            soft: r.memory_soft as f32, hard: r.memory_hard as f32, swap: r.swap as f32, priority: r.priority as f32,
        }).collect()));

        w.window().set_size(slint::PhysicalSize::new(SIZE.0, SIZE.1));
        w.show().unwrap();
        w.set_refresh_secs(3);
        w.set_window_refresh_secs(2);
        w.set_autostart(true);
        w.set_alerts_on(true);
        w.set_notification_on(true);
        w.set_hold(6);
        w.set_repeat(10);
        w.set_visible_secs(15);
        w.set_snooze(30);
        w.set_history_from("14:21".into());
        w.set_config_path("~/.config/resguard/config.toml".into());
        w.set_settings(model(Config::default().system.settings.iter().map(|s| SettingView {
            name: s.name.as_str().into(), help: s.help.as_str().into(), unit: s.unit.as_str().into(),
            current: format!("{} {}", s.recommended * 2, s.unit).trim().into(), value: s.recommended as i32,
            recommended: s.recommended as i32, minimum: s.min as i32, maximum: s.max as i32,
        }).collect()));
        let clean = |heading: &str, name: &str, help: &str, size: &str, chosen| CleanView {
            heading: heading.into(), name: name.into(), help: help.into(), size: size.into(), chosen, enabled: true, ..Default::default()
        };
        w.set_cleanup(model(vec![
            clean("Without a password", "Docker build cache", "Steps kept from building images. The next build takes longer.", "8.3 GB", true),
            clean("", "npm downloads", "Packages kept by npm. They are downloaded again when needed.", "3.1 GB", true),
            clean("", "Trash", "Deletes the files in the trash for good.", "1.8 GB", false),
            clean("", "Old temporary files", "Your own files in /tmp and /var/tmp that nobody has used for 10 days.", "740 MB", false),
            clean("With the administrator password", "Old versions of store apps", "Ubuntu keeps the last version of every snap app after an update. Going back to it is not possible afterwards.", "2.2 GB", true),
            clean("", "System log", "Removes the oldest entries. The newest 200 MB stay.", "1.2 GB", false),
            clean("", "Ubuntu package downloads", "Packages that are installed already. They are downloaded again when needed.", "390 MB", false),
        ]));
        w.global::<Live>().set_clean_disk("412 GB of 468 GB used, 56 GB free. About 17.7 GB can be cleaned.".into());
        w.global::<Live>().set_clean_time("Last scan: 2026-12-29 14:02".into());
        w.global::<Live>().set_clean_chosen("3 chosen, frees about 13.6 GB".into());
        made_up_pages(&w);
        let wave = |base: f32, size: f32, speed: f32| (0..100).map(|i| {
            (base + (i as f32 * speed).sin() * size + (i as f32 * speed * 3.1).sin() * size * 0.4).max(0.0)
        }).collect::<Vec<f32>>();
        let times = |step: i64| (0..100).map(|i| 1_798_520_000 + i * step).collect::<Vec<i64>>();
        let names = |n: &[&str]| n.iter().map(|n| tr(n)).collect();
        let points = charts::Points { times: times(3), names: names(&["Programs", "System", "Waiting for the disk"]), values: vec![wave(38.0, 14.0, 0.11), wave(12.0, 4.0, 0.2), wave(3.0, 3.0, 0.3)] };
        let processor = charts::view(1, tr("Processor use"), points, charts::Unit::Percent, Some((85.0, 95.0)));
        let points = charts::Points { times: times(864), names: names(&["Read", "Write"]), values: vec![wave(9e6, 8e6, 0.13), wave(4e6, 3e6, 0.21)] };
        let traffic = charts::view(1, tr("Disk traffic"), points, charts::Unit::Speed, None);
        let save = |name: &str, size: (u32, u32)| {
            let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(size.0, size.1);
            screen.request_redraw();
            assert!(screen.draw_if_needed(|r| {
                r.render(pixels.make_mut_slice(), size.0 as usize);
            }));
            let mut file = format!("P6 {} {} 255\n", size.0, size.1).into_bytes();
            file.extend_from_slice(pixels.as_bytes());
            std::fs::write(folder.join(format!("{name}.ppm")), file).unwrap();
        };
        // Page, part of the page, only symbols in the sidebar.
        let pages = [
            ("overview", 0, 0, false), ("overview-collapsed", 0, 0, true), ("performance", 7, 0, false), ("performance-disks", 7, 2, false),
            ("processes", 6, 0, false), ("process", 6, 1, false), ("services", 8, 0, false), ("logs", 9, 0, false), ("security", 13, 0, false), ("certificates", 13, 3, false), ("why-slow", 14, 0, false), ("graphics-card", 7, 4, false), ("sensors", 7, 5, false),
            ("limits", 1, 0, false),
            ("warnings", 2, 0, false), ("actions-done", 10, 0, false), ("actions", 10, 1, false), ("docker", 12, 0, false), ("disk-space", 4, 0, false), ("developer-folders", 4, 1, false),
            ("largest-files", 4, 2, false), ("duplicate-files", 4, 3, false), ("settings", 5, 0, false), ("settings-system", 5, 1, false), ("about", 5, 2, false),
        ];
        for (theme, (name, tab, part, collapsed)) in ["dark", "light"].into_iter().flat_map(|t| pages.map(|p| (t, p))) {
            w.set_dark(theme == "dark");
            w.set_tab(tab);
            w.set_settings_tab(part);
            w.set_disk_tab(part);
            w.set_actions_tab(part);
            w.set_security_tab(part);
            let live = w.global::<Live>();
            live.set_process_open(part);
            if tab == 7 {
                made_up_pages(&w);
                if part == 2 {
                    live.set_cores(model(vec![]));
                    live.set_tables(model(vec![]));
                    live.set_groups(model(vec![]));
                } else {
                    live.set_volumes(model(vec![]));
                }
                if part > 3 {
                    live.set_cores(model(vec![]));
                    live.set_tables(model(vec![]));
                    live.set_groups(model(made_up_sensors(part == 4)));
                }
            }
            live.set_part(part);
            live.set_charts(model(if part > 3 { vec![] } else if part == 2 { vec![traffic.clone()] } else { vec![processor.clone()] }));
            w.set_collapsed(collapsed);
            w.set_upgrade(collapsed);
            w.set_check_updates(true);
            // The sidebar needs a moment to change its width.
            slint::platform::update_timers_and_animations();
            std::thread::sleep(Duration::from_millis(200));
            slint::platform::update_timers_and_animations();
            save(&format!("{name}-{theme}"), SIZE);
        }
        w.hide().unwrap();
        let note = |title: &str, detail: &str, apps: &str, page: &str, percent, level| crate::NoteView {
            title: tr(title).into(), detail: detail.into(), apps: apps.into(), page_text: tr(page).into(), percent, level,
        };
        for theme in ["dark", "light"] {
            let t = crate::Tip::new().unwrap();
            t.set_dark(theme == "dark");
            t.set_font("Ubuntu Sans".into());
            t.set_level(2);
            t.set_notes(model(vec![
                note("Memory is almost full", "14.4 of 15.6 GB used", "Google Chrome 4.2 GB, VS Code 2.6 GB, Files 120 MB", "See processes", 92.0, 2),
                note("Processor is very busy", "7.0 of 8 cores used", "Terminal windows 5.1 cores, VS Code 0.9 cores", "See processes", 88.0, 1),
                note("Disk space is getting full", "408 of 468 GB used on /", "", "Free space", 87.0, 1),
            ]));
            t.show().unwrap();
            t.window().set_size(slint::PhysicalSize::new(420, 600));
            slint::platform::update_timers_and_animations();
            let size = (420, t.get_needed() as u32);
            t.window().set_size(slint::PhysicalSize::new(size.0, size.1));
            save(&format!("warning-window-{theme}"), size);
            t.hide().unwrap();
        }
    }

    fn made_up_sensors(card: bool) -> Vec<crate::Group> {
        use performance::fact;
        let group = |heading: &str, help: &str, facts| crate::Group { heading: heading.into(), help: help.into(), facts: model(facts) };
        if card {
            return vec![group("Example graphics 4060", "", vec![fact("Busy", "37%"), fact("Speed now", "2100 / 3105 MHz"), fact("Own memory", "1.9 GB of 8.0 GB"),
                fact("Temperature", "61 °C"), fact("Power", "88 W"), fact("Screens", "DP-1, HDMI-A-1")])];
        }
        vec![
            group("Battery", "Example", vec![fact("Charge", "82%"), fact("State", "In use"), fact("Holds of a new one", "91%"), fact("Charged so far", "143 times")]),
            group("Processor", "coretemp", vec![fact("Package id 0", "61 °C"), fact("Core 0", "58 °C"), fact("Core 1", "61 °C"), fact("Core 2", "57 °C"), fact("Core 3", "59 °C")]),
            group("SSD (NVMe)", "nvme", vec![fact("Composite", "44 °C")]),
            group("Other sensors", "example", vec![fact("fan1", "2140 rpm"), fact("fan2", "1980 rpm")]),
        ]
    }

    fn made_up_pages(w: &Dashboard) {
        use crate::{EventView, FolderRow, Group, LogView, RuleRow, ServiceView, UsageRow, VolumeView};
        use performance::{cells, fact, table};
        let live = w.global::<Live>();
        live.set_computer(model(vec![
            fact("Name", "my-computer"), fact("System", "Ubuntu 24.04.4 LTS"), fact("Kernel", "7.0.0-44-generic"),
            fact("Model", "Example 14"), fact("Processor", "8 × 3.2 GHz"), fact("Memory", "15.6 GB"),
            fact("Running for", "9 h 12 min"), fact("Processes", "412"), fact("Services", "96 running, 1 failed"),
        ]));
        live.set_failed_services(1);
        live.set_cores(model(vec![62.0, 41.0, 18.0, 77.0, 9.0, 33.0, 25.0, 51.0]));
        live.set_groups(model(vec![Group {
            heading: "Example processor".into(), help: "4 cores, 8 threads".into(),
            facts: model(vec![fact("Speed now", "2.9 / 4.3 GHz"), fact("Temperature", "61 °C"), fact("Slowed down by heat", "0 times since the start"),
                fact("Load (1, 5, 15 minutes)", "2.10   1.84   1.32"), fact("Programs waiting for the processor", "3% of the time"), fact("Task switches", "8420 per second")]),
        }]));
        let volume = |name: &str, detail: &str, value: &str, percent, level, note: &str| VolumeView {
            name: name.into(), detail: detail.into(), value: value.into(), percent, level, note: note.into(), action: 0, device: "".into(),
        };
        live.set_volumes(model(vec![
            volume("/", "nvme0n1p4, ext4, files: 12% of the possible number", "220 GB of 468 GB", 47.0, 0, "Full in about 74 days when it goes on like in the last weeks."),
            VolumeView { action: 1, ..volume("/media/backup", "sda1, ext4, files: 2% of the possible number", "1.7 TB of 1.8 TB", 93.0, 1, "") },
            VolumeView { action: 2, ..volume("PHOTOS", "sdb1, exfat, not mounted", "128 GB", 0.0, 0, "") },
        ]));
        live.set_tables(model(vec![table("My processes that use the most processor time", "", ["Process", "App", "Duration", "Processor"], vec![
            cells("node server.js (48213)", "Terminal windows", "3 h 8 min", "24%"), cells("chrome (renderer) (5120)", "Google Chrome", "5 h 12 min", "11%"),
        ])]));
        live.set_process_count("188 processes, 3 working now".into());
        live.set_process_more(true);
        live.set_process(ProcessView {
            pid: 48213, name: "node server.js".into(), detail: "Terminal windows, PID 48213".into(), duration: "3 h 8 min".into(), memory: "2.1 GB".into(),
            cpu: "4%".into(), reason: "Uses a lot of memory".into(), state: 0, protected: false, depth: 0,
        });
        live.set_process_facts(model(vec![fact("State", "Waiting for something to do"), fact("Memory", "2.1 GB"), fact("Processor", "4.1%"),
            fact("User", "me"), fact("Threads", "11"), fact("Open files", "42")]));
        let up: Vec<f32> = (0..60).map(|i| 6.0 + i as f32 * 0.12).collect();
        let busy: Vec<f32> = (0..60).map(|i| 20.0 + (i as f32 * 0.4).sin() * 15.0).collect();
        let points = charts::Points { times: (0..60).map(|i| 1_798_520_000 + i * 2).collect(), names: vec![tr("Processor"), tr("Memory")], values: vec![busy, up] };
        live.set_process_charts(model(vec![charts::view(20, tr("Share of this computer"), points, charts::Unit::Percent, None)]));
        live.set_process_cores(8);
        live.set_cores_max(8);
        let service = |name: &str, about: &str, state: &str, level, duration: &str, memory: &str, start: &str| ServiceView {
            name: name.into(), about: about.into(), state: state.into(), level, duration: duration.into(), memory: memory.into(), at_start: start.into(),
            running: state == "Running", ..Default::default()
        };
        live.set_services(model(vec![
            service("backup.service", "Copy files to the backup disk", "Failed", 2, "", "", "Yes"),
            service("bluetooth.service", "Bluetooth service", "Running", 0, "9 h 22 min", "4 MB", "Yes"),
            service("cron.service", "Regular background program processing daemon", "Running", 0, "9 h 22 min", "18 MB", "Yes"),
            service("cups.service", "CUPS Scheduler", "Running", 0, "9 h 22 min", "9 MB", "Yes"),
            service("docker.service", "Docker Application Container Engine", "Running", 0, "9 h 22 min", "212 MB", "Yes"),
            service("postgresql.service", "PostgreSQL RDBMS", "Not running", 0, "", "", "No"),
        ]));
        live.set_services_count("6 of 201 services".into());
        let log = |time: &str, level, kind: &str, source: &str, message: &str| LogView {
            time: time.into(), level, level_text: kind.into(), source: source.into(), message: message.into(), count: "".into(),
        };
        live.set_logs(model(vec![
            log("12-29 14:02:11", 2, "Error", "backup", "Cannot reach /media/backup: No such device"),
            log("12-29 13:58:40", 1, "Warning", "kernel", "usb 1-2: device descriptor read/64, error -71"),
            log("12-29 13:41:07", 1, "Warning", "NetworkManager", "connectivity check took longer than expected"),
            log("12-29 13:20:55", 2, "Error", "cupsd", "Unable to open listen socket for address [v1.::1]:631"),
        ]));
        live.set_logs_count("4 entries".into());
        let rule = |enabled, title: &str, when, percent, secs, now: &str| RuleRow {
            enabled, title: title.into(), when, percent, for_secs: secs, what: 0, programs: "".into(), now: now.into(),
        };
        live.set_rules(model(vec![
            rule(true, "Memory of the computer over 95% for 20 seconds", 0, 95.0, 20, "Would choose now: node server.js, 13% of the computer"),
            rule(false, "One process uses over 50% of the memory for 60 seconds", 3, 50.0, 60, "Would choose now: node server.js, 13% of the computer"),
        ]));
        live.set_countdown(10);
        live.set_rest(30);
        live.set_events(model(vec![EventView { time: "2026-12-29 14:02".into(), level: 1, kind: "Warning".into(), text: "Memory is getting full. 12.5 of 15.6 GB used".into(), ..Default::default() }]));
        let done = |time: &str, level, text: &str, command: &str, can_undo| EventView {
            time: time.into(), level, text: text.into(), command: command.into(), can_undo, ..Default::default()
        };
        live.set_done(model(vec![
            done("2026-12-29 14:02", 0, "Stop postgresql.service", "systemctl --system stop -- postgresql.service", true),
            done("2026-12-29 13:47", 0, "Move 6 files to the trash", "gio trash -- …", true),
            done("2026-12-29 11:20", 2, "Unmount /media/backup: A program still has files open on it. Close it and try again.", "udisksctl unmount -b /dev/sda1", false),
            done("2026-12-28 17:31", 0, "Remove the image shop:1.2", "docker image rm 5d2e8c1f7a90", false),
        ]));
        let copy = |group, file, name: &str, detail: &str, size: &str, chosen| crate::DuplicateRow { group, file, name: name.into(), detail: detail.into(), size: size.into(), chosen };
        live.set_duplicates(model(vec![
            copy(0, -1, "holiday.mp4", "3 equal files, 2.1 GB each", "4.2 GB", false),
            copy(0, 0, "~/Videos/holiday.mp4", "Changed 2026-07-14", "", false),
            copy(0, 1, "~/Downloads/holiday.mp4", "Changed 2026-08-02", "", true),
            copy(0, 2, "~/Desktop/for mum/holiday.mp4", "Changed 2026-08-03", "", true),
            copy(1, -1, "ubuntu-24.04.iso", "2 equal files, 5.8 GB each", "5.8 GB", false),
            copy(1, 0, "~/Downloads/ubuntu-24.04.iso", "Changed 2026-05-20", "", false),
            copy(1, 1, "~/Downloads/ubuntu-24.04 (1).iso", "Changed 2026-06-11", "", true),
        ]));
        live.set_duplicates_state(2);
        live.set_duplicates_total("10 GB are used more than once.".into());
        live.set_duplicates_chosen("3 chosen, frees about 10 GB".into());
        w.set_has_docker(true);
        let mut facts = vec![fact("Firewall", "On"), fact("Open to the network", "2 ports"), fact("Administrators", "anna"),
            fact("Wrong passwords", "3"), fact("Use of administrator rights", "12 in 30 days"), fact("Certificates that run out soon", "1")];
        facts[5].level = 1;
        live.set_security_facts(model(facts));
        live.set_logins(model(vec![
            table("Wrong passwords", "Many of them from one address mean that somebody is guessing.", ["Account", "From", "Time", ""], vec![
                cells("admin", "203.0.113.9", "2026-12-29 03:12", ""), cells("root", "203.0.113.9", "2026-12-29 03:12", ""), cells("anna", "tty2", "2026-12-28 09:01", ""),
            ]),
            table("Logins", "", ["Account", "From", "Since", "Until"], vec![
                cells("anna", "tty2", "2026-12-29 08:04", "still on"), cells("The computer was started", "", "2026-12-29 08:03", ""),
                cells("anna", "192.0.2.17", "2026-12-28 19:40", "20:15"), cells("anna", "tty2", "2026-12-28 09:02", "18:31"),
            ]),
        ]));
        let certificate = |place: &str, subject: &str, until: &str, left: &str, level| crate::CertificateView { place: place.into(), subject: subject.into(), until: until.into(), left: left.into(), level };
        live.set_certificates(model(vec![
            certificate("shop.example.org", "shop.example.org", "2027-01-08", "10 days left", 1),
            certificate("/etc/ssl/localcerts/mail.pem", "mail.example.org", "2027-03-27", "88 days left", 0),
        ]));
        live.set_certificate_list("shop.example.org".into());
        let reason = |level, title: &str, text: &str, page| crate::ReasonView { level, title: title.into(), text: text.into(), page };
        live.set_reasons(model(vec![
            reason(2, "There is not enough memory", "Ubuntu moves memory to the disk and back, which is many times slower. The biggest: chrome 4.2 GB, code 2.6 GB, node 2.1 GB. End what you do not need.", 6),
            reason(1, "The disk cannot keep up", "Something had to wait for it 31% of the last minute. nvme0n1 is busy 88% of the time, a request takes 14 ms.", 72),
            reason(0, "Services that failed: 1", "backup.service", 8),
        ]));
        live.set_report("Resguard 20261229-1402  2026-12-29 14:02\nUbuntu 24.04.4 LTS, Linux 7.0.0-44-generic\nExample 14\n8 × 3.2 GHz, 4 cores, 8 threads\n\nWhat was found\n- There is not enough memory. Ubuntu moves memory to the disk and back, which is many times slower.\n- The disk cannot keep up. Something had to wait for it 31% of the last minute.\n\nMeasured\nProcessor: 41%, load 5.2, 2.9 / 4.3 GHz, 61 °C\nMemory: 14.9 GB / 15.6 GB\nSwap: 3.1 GB / 4.0 GB, 42 MB/s".into());
        live.set_diagnosis_state(2);
        (live.set_check_disk(true), live.set_check_services(true), live.set_check_heat(true), live.set_check_certificates(true));
        let container = |name: &str, image: &str, state: &str, level, memory: &str, cpu: &str| crate::ContainerView {
            id: name.into(), name: name.into(), image: image.into(), state: state.into(), level, running: !memory.is_empty(), memory: memory.into(), cpu: cpu.into(), ..Default::default()
        };
        live.set_containers(model(vec![
            container("shop-web", "shop:1.4", "Running", 0, "182 MB", "2%"),
            container("shop-database", "postgres:17", "Running", 0, "96 MB", "0%"),
            container("mail-test", "mailpit:latest", "Has a problem", 2, "21 MB", "1%"),
            container("old-experiment", "python:3.13", "Not running", 0, "", ""),
        ]));
        let folder = |header, name: &str, detail: &str, size: &str, chosen, locked, open| FolderRow {
            header, kind: 0, item: 0, name: name.into(), detail: detail.into(), size: size.into(), chosen, locked, open,
        };
        live.set_folders(model(vec![
            folder(true, "Node.js packages", "3 folders.  Folder node_modules. Comes back with npm install.", "2.9 GB", 1, false, true),
            folder(false, "~/projects/shop/node_modules", "Project last changed 210 days ago.", "1.6 GB", 2, false, false),
            folder(false, "~/projects/blog/node_modules", "Project last changed 96 days ago.", "840 MB", 2, false, false),
            folder(false, "~/projects/api/node_modules", "In use by a program now.", "510 MB", 0, true, false),
            folder(true, "Terraform", "6 folders.  Folder .terraform: providers and modules. Comes back with terraform init.", "4.2 GB", 2, false, false),
            folder(true, "Terragrunt", "2 folders.  Folder .terragrunt-cache. Comes back with the next terragrunt command.", "1.1 GB", 0, false, false),
            folder(true, "Python environments", "4 folders.  Folders venv and .venv with installed packages. Comes back with pip install.", "1.9 GB", 0, false, false),
        ]));
        live.set_folders_state(2);
        live.set_folders_total("15 folders with 10.1 GB found.".into());
        live.set_folders_chosen("8 chosen, frees about 6.6 GB".into());
        let usage = |name: &str, size: &str, share, folder| UsageRow { name: name.into(), path: "".into(), size: size.into(), share, folder, note: if folder { "" } else { "~/Videos" }.into() };
        live.set_usage_state(2);
        live.set_usage_path("~".into());
        live.set_usage_total("184 GB".into());
        live.set_usage_folders(model(vec![usage("projects", "71 GB", 100.0, true), usage("Videos", "52 GB", 73.0, true), usage("Downloads", "24 GB", 34.0, true), usage("Pictures", "18 GB", 25.0, true)]));
        live.set_usage_files(model(vec![usage("holiday.mp4", "8.4 GB", 100.0, false), usage("party.mp4", "6.2 GB", 74.0, false)]));
        live.set_history_on(true);
        live.set_history_days(30);
        live.set_update_state(tr("This is the newest version.").into());
        live.set_update_checked(trf("Last checked: {}", &["2026-12-29 14:02"]).into());
    }

    #[test]
    fn the_taskbar_ignores_tiny_changes() {
        let c = Config::default();
        let of = |k| c.metrics.0.iter().find(|m| m.kind == k).unwrap();
        let (memory, download) = (of(Kind::Memory), of(Kind::Download));
        let r = |percent, used| Reading { percent, used, max: 1e9, guess: false };
        assert!(is_near(memory, &r(50.0, 0.0), &r(51.0, 0.0)) && !is_near(memory, &r(50.0, 0.0), &r(53.0, 0.0)));
        assert!(!is_near(memory, &r(79.5, 0.0), &r(80.5, 0.0)), "a new level is shown at once");
        assert!(is_near(download, &r(0.0, 2e3), &r(0.0, 6e4)), "background traffic");
        assert!(is_near(download, &r(0.0, 5e6), &r(0.0, 5.5e6)) && !is_near(download, &r(0.0, 5e6), &r(0.0, 9e6)));
    }

    #[test]
    fn slider_text_explains_the_value() {
        MACHINE.set(Machine { cores: 12.0, memory: 16 << 30, swap: 4 << 30 });
        assert_eq!(rule_text("cpu", 50.0), "50%  (6.0 cores)");
        assert_eq!(rule_text("soft", 50.0), "50%  (8.0 GB)");
        assert_eq!(rule_text("hard", 100.0), "No limit");
        assert_eq!(rule_text("priority", 500.0), "Higher (500)");
    }
}
