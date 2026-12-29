//! Connects measurements, taskbar item, windows and limits. Runs on the UI thread.

mod actions;
mod charts;
#[path = "app/disk.rs"]
mod disk_page;
#[path = "app/logs.rs"]
mod logs_page;
mod performance;
#[path = "app/processes.rs"]
mod process_page;
#[path = "app/services.rs"]
mod services_page;

use crate::alerts::State;
use crate::config::{Config, Format, Gesture, Kind, Labels, Metric};
use crate::events::Events;
use crate::i18n::{self, tr, trf};
use crate::icons::{self, Glyph};
use crate::limits::{self, Applied, Machine};
use crate::memory::Watch;
use crate::processes::{self, Id, Process, ProcessSampler, Reason};
use crate::sample::{self, Level, Reading, Sampler, level};
use crate::tray::{self, Event, Tray};
use crate::units::{self, App as RunningApp, AppSampler};
use crate::update::{self, Updates};
use crate::{Api, AppView, CleanView, Dashboard, Live, MetricView, ProcessView, RuleView, SettingView, Tip, system};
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
    by_cpu: bool,
    /// Processes that were asked to end, and when.
    ending: HashMap<Id, Instant>,
    history: Vec<VecDeque<f32>>,
    /// When the values of `history` were measured.
    times: VecDeque<i64>,
    alerts: Vec<State>,
    quiet_until: Option<Instant>,
    tray: Option<Handle<Tray>>,
    tray_shown: Option<Tray>,
    window: Option<Dashboard>,
    tip: Option<Tip>,
    tick: Timer,
    tip_timer: Timer,
    message_timer: Timer,
    worker: Sender<Job>,
    applied: Arc<Mutex<Applied>>,
    limits_at: Option<Instant>,
    /// Last look for caches to give back.
    tidied: Instant,
    system_now: Vec<Option<i64>>,
    system_new: BTreeMap<String, i64>,
    clean: Vec<(String, String, bool)>, // size, state, busy
    updates: Updates,
    upgrading: bool,
    performance: performance::Performance,
    opened: process_page::Opened,
    services: services_page::Services,
    logs: logs_page::Logs,
    disk: disk_page::Disk,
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
        Event::Snooze => {
            with(App::snooze);
        }
        Event::Interval(secs) => {
            with(|a| a.option("refresh", secs as i32));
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
        let i = a.config.metrics.0.iter().position(|m| m.kind == Kind::Memory).unwrap_or(0);
        a.apps = a.app_sampler.read(&a.config.general.app_names);
        a.warn(i, Level::Warn);
    });
}

pub fn status() -> String {
    with(|a| a.label()).unwrap_or_default()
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
        by_cpu: false,
        ending: HashMap::new(),
        history: vec![],
        times: VecDeque::new(),
        alerts: vec![],
        quiet_until: None,
        tray: None,
        tray_shown: None,
        window: None,
        tip: None,
        tick: Timer::default(),
        tip_timer: Timer::default(),
        message_timer: Timer::default(),
        worker,
        applied: Arc::new(Mutex::new(Applied::load())),
        limits_at: None,
        tidied: Instant::now(),
        system_now: vec![],
        system_new: BTreeMap::new(),
        clean: vec![],
        updates: Updates::load(),
        upgrading: false,
        performance: performance::Performance::default(),
        opened: process_page::Opened::default(),
        services: services_page::Services::default(),
        logs: logs_page::Logs::default(),
        disk: disk_page::Disk::default(),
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
        self.step_actions();
        let due = self
            .limits_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(self.config.limits.reapply_secs));
        if due {
            self.sync_limits();
        }
        self.look_for_update();
        match self.tab() {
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
        if warning || self.tab() == Some(0) {
            self.apps = self.app_sampler.read(&self.config.general.app_names);
        }
        if self.tab() == Some(6) {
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

    // ---- taskbar ----

    fn tray_state(&self) -> Tray {
        let c = &self.config;
        let pairs = || c.metrics.0.iter().zip(&self.readings);
        let quiet = self.is_quiet();
        let first = c.metrics.0.iter().find(|m| m.in_panel).filter(|_| icons::in_use(&c.panel));
        let picture = first.and_then(Glyph::of);
        Tray {
            label: self.label(),
            // Steps of 5: a new picture for every percent is work for GNOME that nobody can see.
            bars: if picture.is_some() {
                vec![]
            } else {
                pairs()
                    .filter(|(m, _)| m.in_panel)
                    .map(|(m, r)| ((r.percent / 5.0).round() * 5.0, level(r.percent, m)))
                    .collect()
            },
            picture,
            toggle_text: match c.panel.format {
                Format::Percent => tr("Show used / maximum"),
                Format::Value => tr("Show percentage"),
            },
            snooze_text: if quiet {
                tr("Turn warnings on again")
            } else {
                trf("Pause warnings for {} minutes", &[&c.alerts.snooze_minutes.to_string()])
            },
            interval: c.general.refresh_secs,
            intervals: c.general.interval_choices.clone(),
            vietnamese: i18n::active(),
            double_click: c.panel.double_click,
            middle_click: c.panel.middle_click,
            scroll: c.panel.scroll,
        }
    }

    fn update_tray(&mut self) {
        let new = self.tray_state();
        if self.tray_shown.as_ref() == Some(&new) {
            return;
        }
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
        self.update_tray();
        self.show_live();
    }

    // ---- warnings ----

    fn is_quiet(&self) -> bool {
        self.quiet_until.is_some_and(|t| Instant::now() < t)
    }

    fn snooze(&mut self) {
        self.quiet_until = if self.is_quiet() {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(self.config.alerts.snooze_minutes * 60))
        };
        self.hide_tip();
        self.update_tray();
    }

    fn check_alerts(&mut self) {
        self.alerts.resize_with(self.config.metrics.0.len(), State::default);
        if !self.config.alerts.enabled || self.is_quiet() {
            return;
        }
        let now = Instant::now();
        let mut worst: Option<(usize, Level)> = None;
        for (i, m) in self.config.metrics.0.iter().enumerate().filter(|(_, m)| m.alert) {
            if let Some(l) = self.alerts[i].step(now, self.readings[i].percent, m, &self.config.alerts)
                && worst.is_none_or(|(_, w)| l > w) {
                    worst = Some((i, l));
                }
        }
        if let Some((i, l)) = worst {
            self.warn(i, l);
        }
    }

    fn warn(&mut self, i: usize, l: Level) {
        if self.config.metrics.0.get(i).is_some_and(|m| !matches!(m.kind, Kind::Disk | Kind::Io)) {
            self.apps = self.app_sampler.read(&self.config.general.app_names);
        }
        let (Some(m), Some(r)) = (self.config.metrics.0.get(i), self.readings.get(i)) else { return };
        let heading = heading(m, l);
        let detail = match m.kind {
            Kind::Io => trf("Programs waited for the disk {} of the time.", &[&sample::percent_text(r)]),
            Kind::Disk => trf("{} used on {}", &[&sample::value_text(m.kind, r), &m.path]),
            _ => trf("{} used", &[&sample::value_text(m.kind, r)]),
        };
        let apps = self.heaviest(m.kind);
        let (percent, a) = (r.percent as f32, self.config.alerts.clone());
        // Memory and processor: the page where the cause can be ended.
        let page = match m.kind {
            Kind::Disk => 4,
            Kind::Io => 0,
            _ => 6,
        };
        self.describe_warning(l, format!("{heading}. {detail}"));
        if a.notification {
            let (h, d) = (heading.clone(), format!("{detail}\n{apps}"));
            let urgency = if l == Level::Critical { "critical" } else { "normal" };
            self.job(move || {
                if let Err(e) = units::run("notify-send", &["-a", "Resguard", "-u", urgency, "--", &h, d.trim()]) {
                    eprintln!("resguard: {e}");
                }
            });
        }
        // The question about an automatic action is more important.
        if a.tooltip
            && !self.is_counting_down()
            && let Err(e) = self.show_tip(&heading, &detail, &apps, l, percent, page) {
                eprintln!("resguard: warning window: {e}");
            }
    }

    fn heaviest(&self, kind: Kind) -> String {
        let mut v = self.apps.clone();
        let list = |v: &[RunningApp], f: &dyn Fn(&RunningApp) -> String| {
            v.iter().take(3).map(|a| format!("{}  {}", shown_name(a), f(a))).collect::<Vec<_>>().join("\n")
        };
        match kind {
            Kind::Cpu => {
                v.sort_by(|a, b| b.cores.total_cmp(&a.cores));
                list(&v, &|a| trf("{} cores", &[&format!("{:.1}", a.cores)]))
            }
            Kind::Memory | Kind::Swap => list(&v, &|a| sample::size(a.memory as f64)),
            Kind::Disk | Kind::Io => String::new(),
        }
    }

    fn show_tip(&mut self, heading: &str, detail: &str, apps: &str, l: Level, percent: f32, page: i32) -> Result<(), String> {
        let tip = self.new_tip()?;
        tip.set_open_text(match page { 4 => tr("Free space"), 6 => tr("See processes"), _ => tr("See details") }.into());
        tip.set_heading(heading.into());
        tip.set_detail(detail.into());
        tip.set_apps(apps.into());
        tip.set_level(l as i32);
        tip.set_percent(percent);
        tip.set_pause_text(trf("Pause {} min", &[&self.config.alerts.snooze_minutes.to_string()]).into());
        // Later, because the window must not be dropped inside its own callback.
        tip.on_dismiss(|| post(App::hide_tip));
        tip.on_pause(|| {
            post(|a| {
                if !a.is_quiet() {
                    a.snooze();
                }
            })
        });
        tip.on_open(move || {
            post(move |a| {
                a.hide_tip();
                a.open(page);
            })
        });
        self.show_new_tip(tip)?;
        let visible = Duration::from_secs(self.config.alerts.visible_secs);
        self.tip_timer.start(TimerMode::SingleShot, visible, || {
            with(App::hide_tip);
        });
        Ok(())
    }

    /// The countdown of an automatic action. Stays until it is answered or over.
    fn ask_tip(&mut self, heading: &str, detail: &str, percent: f32, [keep, now]: [String; 2]) -> Result<(), String> {
        let tip = self.new_tip()?;
        tip.set_question(true);
        tip.set_heading(heading.into());
        tip.set_detail(detail.into());
        tip.set_level(Level::Critical as i32);
        tip.set_percent(percent);
        tip.set_open_text(keep.into());
        tip.set_pause_text(now.into());
        tip.on_open(|| post(App::keep_running));
        tip.on_pause(|| post(App::act));
        self.show_new_tip(tip)
    }

    fn new_tip(&mut self) -> Result<Tip, String> {
        self.hide_tip();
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
        Ok(tip)
    }

    fn show_new_tip(&mut self, tip: Tip) -> Result<(), String> {
        tip.show().map_err(|e| e.to_string())?;
        self.tip = Some(tip);
        self.place_tip();
        // The final height is known after the first layout.
        Timer::single_shot(Duration::from_millis(60), || {
            with(|a| a.place_tip());
        });
        Ok(())
    }

    fn place_tip(&self) {
        let Some(tip) = &self.tip else { return };
        let a = &self.config.alerts;
        let size = tip.window().size();
        let screen = tip
            .window()
            .with_winit_window(|w| w.primary_monitor().or_else(|| w.available_monitors().next()))
            .flatten();
        let Some(screen) = screen else { return };
        let (pos, area) = (screen.position(), screen.size());
        let x = if a.corner.ends_with("left") {
            pos.x + a.margin_x
        } else {
            pos.x + area.width as i32 - size.width as i32 - a.margin_x
        };
        let y = if a.corner.starts_with("bottom") {
            pos.y + area.height as i32 - size.height as i32 - a.margin_y
        } else {
            pos.y + a.margin_y
        };
        tip.window().set_position(slint::PhysicalPosition::new(x, y));
    }

    fn hide_tip(&mut self) {
        self.tip_timer.stop();
        if let Some(t) = self.tip.take() {
            let _ = t.hide();
        }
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
        self.clean.clear();
        self.restart_tick();
        self.measure();
        self.update_tray();
        self.sync_limits();
        self.show_all();
    }

    fn open(&mut self, tab: i32) {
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
            i18n::select(&self.config.general.language);
            self.restart_tick();
            self.load_system();
            self.show_all();
        }
        if let Some(w) = &self.window {
            // 3 was a page of its own before it became a part of the settings.
            w.set_settings_tab((tab == 3) as i32);
            w.set_tab(if tab == 3 { 5 } else { tab });
            if let Err(e) = w.show() {
                eprintln!("resguard: window: {e}");
            }
            w.window().with_winit_window(|w| w.focus_window());
        }
        self.tab_opened(tab);
    }

    fn window_closed(&mut self) {
        self.window = None;
        // The parts of the window are freed a moment later.
        Timer::single_shot(Duration::from_secs(1), crate::memory::trim);
        self.apps = vec![];
        self.processes = vec![];
        self.process_sampler = ProcessSampler::default();
        self.process_filter.clear();
        self.opened = process_page::Opened::default();
        self.logs = logs_page::Logs::default();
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
            10 => self.step_actions(),
            3 => {
                self.load_system();
                self.show_system();
            }
            4 => {
                self.measure_cleanup();
                self.show_folders();
                self.show_usage();
            }
            _ => {}
        }
        self.show_live();
    }

    /// Values that change all the time.
    fn show_live(&mut self) {
        match self.tab() {
            Some(6) => self.show_process(),
            Some(7) => self.show_performance(),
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
            let l = level(r.percent, m);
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
                percent_text: sample::percent_text(r).into(),
                value_text: sample::value_text(m.kind, r).into(),
                level: l as i32,
                level_text: match l { Level::Ok => tr("OK"), Level::Warn => tr("High"), Level::Critical => tr("Critical") }.into(),
                warn: m.warn as f32,
                critical: m.critical as f32,
                in_panel: m.in_panel,
                in_overview: m.in_overview,
                alert: m.alert,
                history: model(values),
            });
        }
        update_model(&w.get_metrics(), views, |m| w.set_metrics(m));
        w.set_history_from(self.times.front().map(|t| crate::history::clock(*t)).unwrap_or_default().into());
        w.set_summary(worst.1.into());
        w.set_summary_level(worst.0 as i32);
        let most = self.apps.first().map(|a| a.memory).unwrap_or(1).max(1) as f32;
        let apps = self
            .apps
            .iter()
            .take(c.general.top_apps)
            .map(|a| AppView {
                name: shown_name(a).into(),
                memory: sample::size(a.memory as f64).into(),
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
            all.any(|(m, r)| kinds.contains(&m.kind) && level(r.percent, m) > Level::Ok)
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
        let mut list: Vec<&Process> = self.processes.iter().collect();
        list.sort_by(|a, b| {
            if self.by_cpu { b.cores.total_cmp(&a.cores).then(b.memory.cmp(&a.memory)) } else { b.memory.cmp(&a.memory) }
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
        w.set_process_sort(self.by_cpu as i32);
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
            detail: trf("{}, running for {}, PID {}", &[&tr(&app), &duration(p.age_secs), &p.id.pid.to_string()]).into(),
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
        w.set_corner(CORNERS.iter().position(|x| *x == a.corner).unwrap_or(0) as i32);
        w.set_login_needed(!icons::font_ready());
        w.set_labels((c.panel.labels == Labels::Text) as i32);
        w.set_click(if c.panel.click == Gesture::Open { 1 } else { 0 });
        w.set_alerts_on(a.enabled);
        w.set_tooltip_on(a.tooltip);
        w.set_notification_on(a.notification);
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

    // ---- new versions ----

    fn look_for_update(&mut self) {
        if !self.config.general.check_updates || !self.updates.start() {
            return;
        }
        self.job(|| match update::latest() {
            Ok(latest) => post(|a| {
                a.updates.found(latest);
                a.show_update();
            }),
            // Often there is just no connection; it is tried again later.
            Err(e) => eprintln!("resguard: no answer about new versions: {e}"),
        });
    }

    fn show_update(&self) {
        let Some(w) = &self.window else { return };
        let on = self.config.general.check_updates;
        w.set_check_updates(on);
        w.set_upgrade(on && self.updates.newer_than(crate::VERSION).is_some());
        w.set_upgrading(self.upgrading);
    }

    fn upgrade(&mut self) {
        let Some(release) = self.updates.newer_than(crate::VERSION).map(String::from) else { return };
        if self.upgrading {
            return;
        }
        self.upgrading = true;
        self.show_update();
        // Not in the queue of the other jobs: limits must still work during the download.
        std::thread::spawn(move || {
            let result = update::install(&release);
            post(move |a| {
                a.upgrading = false;
                a.show_update();
                if let Err(e) = result {
                    eprintln!("resguard: upgrade: {e}");
                    a.say(&tr("The upgrade did not work. Details: journalctl --user -u resguard-upgrade"), true);
                }
            });
        });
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
                        a.say(&if undo { tr("Ubuntu settings restored.") } else { tr("Ubuntu settings changed.") }, false);
                    }
                    Err(e) => a.say(first_line(&e), true),
                }
                a.show_system();
            });
        });
    }

    // ---- clean up ----

    fn measure_cleanup(&mut self) {
        let actions = self.config.cleanup.actions.clone();
        self.clean.resize(actions.len(), (String::new(), String::new(), false));
        for (c, a) in self.clean.iter_mut().zip(&actions) {
            if c.0.is_empty() && !a.paths.is_empty() {
                c.0 = "…".into();
            }
        }
        self.show_cleanup();
        std::thread::spawn(move || {
            let _small = Watch::start();
            for (i, a) in actions.iter().enumerate() {
                let size = folder_size(&a.paths);
                post(move |app| {
                    if let Some(c) = app.clean.get_mut(i) {
                        c.0 = size;
                    }
                    app.show_cleanup();
                });
            }
        });
    }

    fn show_cleanup(&mut self) {
        self.clean.resize(self.config.cleanup.actions.len(), (String::new(), String::new(), false));
        let Some(w) = &self.window else { return };
        let views = self
            .config
            .cleanup
            .actions
            .iter()
            .zip(&self.clean)
            .map(|(a, (size, state, busy))| CleanView {
                name: tr(&a.name).into(),
                help: tr(&a.help).into(),
                size: size.as_str().into(),
                state: state.as_str().into(),
                busy: *busy,
            })
            .collect();
        update_model(&w.get_cleanup(), views, |m| w.set_cleanup(m));
    }

    fn clean(&mut self, i: usize) {
        let Some(a) = self.config.cleanup.actions.get(i).cloned() else { return };
        self.clean[i].1.clear();
        self.clean[i].2 = true;
        self.show_cleanup();
        std::thread::spawn(move || {
            let _small = Watch::start();
            let result = units::run("sh", &["-c", &a.command]);
            let size = folder_size(&a.paths);
            post(move |app| {
                if let Some(c) = app.clean.get_mut(i) {
                    let state = match result {
                        Ok(_) => tr("Done."),
                        Err(e) => trf("Did not work: {}", &[first_line(&e)]),
                    };
                    *c = (size, state, false);
                }
                app.show_cleanup();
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
                Ok(_) => a.say(&trf("{} is closed.", &[&label]), false),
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

fn duration(secs: f64) -> String {
    let m = (secs / 60.0) as u64;
    match m {
        0 => tr("less than a minute"),
        1..60 => trf("{} min", &[&m.to_string()]),
        60..1440 => trf("{} h {} min", &[&(m / 60).to_string(), &(m % 60).to_string()]),
        _ => trf("{} d {} h", &[&(m / 1440).to_string(), &(m / 60 % 24).to_string()]),
    }
}

/// Only apps started by the user; closing a desktop service would end the session.
fn closable(a: &RunningApp) -> bool {
    a.user && a.units.iter().all(|u| u.ends_with(".scope") && u != "init.scope")
}

fn heading(m: &Metric, l: Level) -> String {
    let critical = l == Level::Critical;
    match m.kind {
        Kind::Cpu if critical => trf("{} is at its limit", &[&tr(&m.name)]),
        Kind::Cpu => trf("{} is very busy", &[&tr(&m.name)]),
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

fn folder_size(paths: &[String]) -> String {
    let home = crate::config::home();
    let full: Vec<String> = paths
        .iter()
        .map(|p| match p.strip_prefix("~/") {
            Some(rest) => home.join(rest).display().to_string(),
            None => p.clone(),
        })
        .collect();
    if full.is_empty() {
        return String::new();
    }
    let total: f64 = full
        .iter()
        .filter_map(|p| units::run("nice", &["-n", "19", "du", "-sB1", "--", p]).ok())
        .filter_map(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .sum();
    if total < 1024.0 * 1024.0 { tr("Empty") } else { sample::size(total) }
}

/// Connects the buttons of the window.
fn connect(w: &Dashboard) {
    performance::connect(w);
    process_page::connect(w);
    services_page::connect(w);
    logs_page::connect(w);
    disk_page::connect(w);
    actions::connect(w);
    let api = w.global::<Api>();
    api.on_upgrade(|| {
        with(App::upgrade);
    });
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
    api.on_sort_processes(|i| {
        with(|a| {
            a.by_cpu = i == 1;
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
            if let Some(m) = a.config.metrics.0.get_mut(i as usize) {
                m.in_panel = on;
                a.save();
                a.update_tray();
                a.show_live();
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
    api.on_clean(|i| {
        with(|a| a.clean(i as usize));
    });
    api.on_open_config(|| {
        with(|a| {
            let p = a.path.display().to_string();
            // Own scope and thread: the editor may stay open longer than Resguard.
            std::thread::spawn(move || {
                let args = ["--user", "--scope", "--quiet", "--slice=app.slice", "--", "xdg-open", &p];
                if let Err(e) = units::run("systemd-run", &args) {
                    post(move |a| a.say(&trf("Cannot open the file: {}", &[first_line(&e)]), true));
                }
            });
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
        api.on_clean(move |i| l.borrow_mut().push(format!("clean {i}")));
        let l = log.clone();
        api.on_system_apply(move || l.borrow_mut().push("apply".into()));
        api.on_rule_text(|f, v| rule_text(&f, v).into());
        w.set_presets(model(vec!["Balanced".into()]));
        let rule = |enabled| RuleView {
            name: "All".into(), help: "".into(), enabled, cpu: 85.0, soft: 75.0, hard: 85.0, swap: 60.0, priority: 100.0,
        };
        w.set_rules(model(vec![rule(false)]));
        w.set_apps(model(vec![AppView {
            name: "Chrome".into(), memory: "1 GB".into(), cpu: "1%".into(), share: 50.0, closable: true,
        }]));
        w.set_cleanup(model(vec![CleanView {
            name: "Trash".into(), help: "".into(), size: "1 GB".into(), state: "".into(), busy: false,
        }]));
        w.show().unwrap();

        press(&w, "Close");
        assert!(log.borrow().is_empty(), "closing an app needs a second click");
        press(&w, "Really close?");
        assert_eq!(log.take(), ["close Chrome"]);

        press(&w, "Processes");
        let l = log.clone();
        w.global::<Api>().on_end_process(move |pid, force| l.borrow_mut().push(format!("end {pid} {force}")));
        let row = |state, protected| ProcessView {
            pid: 42, name: "x".into(), detail: "".into(), memory: "".into(), cpu: "".into(), reason: "".into(), state, protected, depth: 0,
        };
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

        press(&w, "Free disk space");
        press(&w, "Remove");
        assert!(log.borrow().is_empty(), "removing needs a second click");
        press(&w, "Really remove?");
        assert_eq!(log.take(), ["clean 0"]);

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
        let service = |protected| crate::ServiceView { name: "cron.service".into(), running: true, protected, ..Default::default() };
        live.set_service(service(false));
        live.set_service_open(true);
        press(&w, "Stop");
        assert!(log.borrow().is_empty(), "stopping a service needs a second click");
        press(&w, "Really: Stop?");
        assert_eq!(log.take(), ["service stop"]);
        live.set_service(service(true));
        assert!(ElementHandle::find_by_accessible_label(&w, "Stop").next().is_none(), "protected services have no buttons");

        press(&w, "Free disk space");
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

        press(&w, "Automatic actions");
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
                warn, critical, in_panel: true, in_overview: true, alert: true, history: model(history.collect()),
            }
        };
        w.set_metrics(model(vec![
            metric("Processor", 34.0, "2.7 of 8 cores", 85.0, 95.0, 9.0),
            metric("Memory", 80.0, "12.5 of 15.6 GB", 78.0, 90.0, 4.0),
            metric("Disk", 47.0, "220 of 468 GB", 85.0, 95.0, 0.2),
        ]));
        let app = |name: &str, memory: &str, cpu: &str, share, closable| AppView {
            name: name.into(), memory: memory.into(), cpu: cpu.into(), share, closable,
        };
        w.set_apps(model(vec![
            app("Google Chrome", "4.2 GB", "12%", 100.0, true),
            app("VS Code", "2.6 GB", "9%", 62.0, true),
            app("GNOME desktop", "640 MB", "3%", 15.0, false),
            app("Terminal windows", "410 MB", "6%", 10.0, true),
            app("Files", "120 MB", "0%", 3.0, true),
        ]));
        let process = |pid, name: &str, detail: &str, memory: &str, cpu: &str, reason: &str| ProcessView {
            pid, name: name.into(), detail: format!("{detail}, PID {pid}").into(), memory: memory.into(), cpu: cpu.into(),
            reason: reason.into(), state: 0, protected: name == "gnome-shell", depth: 0,
        };
        let heavy = process(48213, "node server.js", "Terminal windows, running for 3 h", "2.1 GB", "4%", "Uses a lot of memory");
        let old = process(39120, "python3 train.py", "Terminal windows, running for 6 h", "910 MB", "11%",
            "Still running although its terminal command has ended");
        let plain = |p: &ProcessView| ProcessView { reason: "".into(), ..p.clone() };
        w.set_suggested(model(vec![heavy.clone(), old.clone()]));
        w.set_processes(model(vec![
            plain(&heavy),
            process(5120, "chrome", "Google Chrome, running for 5 h", "1.3 GB", "5%", ""),
            process(6044, "code", "VS Code, running for 5 h", "980 MB", "3%", ""),
            plain(&old),
            process(2310, "gnome-shell", "GNOME desktop, running for 9 h", "420 MB", "3%", ""),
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
        w.set_cleanup(model(Config::default().cleanup.actions.iter().zip(["1.8 GB", "240 MB", "3.1 GB", "620 MB", ""]).map(|(a, size)| CleanView {
            name: a.name.as_str().into(), help: a.help.as_str().into(), size: size.into(), state: "".into(), busy: false,
        }).collect()));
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
        // Page, part of the page, only symbols in the sidebar.
        let pages = [
            ("overview", 0, 0, false), ("overview-collapsed", 0, 0, true), ("performance", 7, 0, false), ("performance-disks", 7, 2, false),
            ("processes", 6, 0, false), ("process", 6, 1, false), ("services", 8, 0, false), ("logs", 9, 0, false), ("limits", 1, 0, false),
            ("warnings", 2, 0, false), ("actions", 10, 0, false), ("disk-space", 4, 0, false), ("developer-folders", 4, 1, false),
            ("largest-files", 4, 2, false), ("settings", 5, 0, false), ("settings-system", 5, 1, false),
        ];
        for (theme, (name, tab, part, collapsed)) in ["dark", "light"].into_iter().flat_map(|t| pages.map(|p| (t, p))) {
            w.set_dark(theme == "dark");
            w.set_tab(tab);
            w.set_settings_tab(part);
            w.set_disk_tab(part);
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
            }
            live.set_part(part);
            live.set_charts(model(if part == 2 { vec![traffic.clone()] } else { vec![processor.clone()] }));
            w.set_collapsed(collapsed);
            w.set_upgrade(collapsed);
            w.set_check_updates(true);
            // The sidebar needs a moment to change its width.
            slint::platform::update_timers_and_animations();
            std::thread::sleep(Duration::from_millis(200));
            slint::platform::update_timers_and_animations();
            let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(SIZE.0, SIZE.1);
            screen.request_redraw();
            assert!(screen.draw_if_needed(|r| {
                r.render(pixels.make_mut_slice(), SIZE.0 as usize);
            }));
            let mut file = format!("P6 {} {} 255\n", SIZE.0, SIZE.1).into_bytes();
            file.extend_from_slice(pixels.as_bytes());
            std::fs::write(folder.join(format!("{name}-{theme}.ppm")), file).unwrap();
        }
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
            name: name.into(), detail: detail.into(), value: value.into(), percent, level, note: note.into(),
        };
        live.set_volumes(model(vec![
            volume("/", "nvme0n1p4, ext4, files: 12% of the possible number", "220 GB of 468 GB", 47.0, 0, "Full in about 74 days when it goes on like in the last weeks."),
            volume("/media/backup", "sda1, ext4, files: 2% of the possible number", "1.7 TB of 1.8 TB", 93.0, 1, ""),
        ]));
        live.set_tables(model(vec![table("My processes that use the most processor time", "", ["Process", "App", "PID", "Processor"], vec![
            cells("node server.js", "Terminal windows", "48213", "24%"), cells("chrome (renderer)", "Google Chrome", "5120", "11%"),
        ])]));
        live.set_process_count("188 processes, 3 working now".into());
        live.set_process_more(true);
        live.set_process(ProcessView {
            pid: 48213, name: "node server.js".into(), detail: "Terminal windows, running for 3 h, PID 48213".into(), memory: "2.1 GB".into(),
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
        let service = |name: &str, about: &str, state: &str, level, memory: &str, start: &str| ServiceView {
            name: name.into(), about: about.into(), state: state.into(), level, memory: memory.into(), at_start: start.into(),
            running: state == "Running", ..Default::default()
        };
        live.set_services(model(vec![
            service("backup.service", "Copy files to the backup disk", "Failed", 2, "", "Yes"),
            service("bluetooth.service", "Bluetooth service", "Running", 0, "4 MB", "Yes"),
            service("cron.service", "Regular background program processing daemon", "Running", 0, "18 MB", "Yes"),
            service("cups.service", "CUPS Scheduler", "Running", 0, "9 MB", "Yes"),
            service("docker.service", "Docker Application Container Engine", "Running", 0, "212 MB", "Yes"),
            service("postgresql.service", "PostgreSQL RDBMS", "Not running", 0, "", "No"),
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
        live.set_events(model(vec![EventView { time: "2026-12-29 14:02".into(), level: 1, kind: "Warning".into(), text: "Memory is getting full. 12.5 of 15.6 GB used".into() }]));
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
        let usage = |name: &str, size: &str, share, folder| UsageRow { name: name.into(), path: "".into(), size: size.into(), share, folder };
        live.set_usage_state(2);
        live.set_usage_path("~".into());
        live.set_usage_total("184 GB".into());
        live.set_usage_folders(model(vec![usage("projects", "71 GB", 100.0, true), usage("Videos", "52 GB", 73.0, true), usage("Downloads", "24 GB", 34.0, true), usage("Pictures", "18 GB", 25.0, true)]));
        live.set_usage_files(model(vec![usage("~/Videos/holiday.mp4", "8.4 GB", 100.0, false), usage("~/Downloads/ubuntu.iso", "6.2 GB", 74.0, false)]));
        live.set_history_on(true);
        live.set_history_days(30);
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
