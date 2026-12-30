//! Resguard: resource usage in the Ubuntu taskbar, warnings, and limits for apps.

mod act;
mod alerts;
mod app;
mod auto;
mod checks;
mod cleaning;
mod config;
mod connections;
mod diagnosis;
mod docker;
mod duplicates;
mod events;
mod finder;
mod hardware;
mod history;
mod i18n;
mod icons;
mod limits;
mod logs;
mod memory;
mod network;
mod processes;
mod sample;
mod security;
mod services;
mod system;
mod tray;
mod units;
mod update;
mod vitals;

slint::include_modules!();

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

/// The release tag, see `build.rs`.
pub const VERSION: &str = env!("RESGUARD_VERSION");

const HELP: &str = "Resguard - resource monitor and limiter for the Ubuntu taskbar

  resguard                 start in the taskbar (or open the window when it runs already)
  resguard open [0-14]     open the window on a page (6 = processes, 7 = performance,
                           8 = services, 9 = logs, 10 = actions, 13 = security,
                           14 = why is it slow)
  resguard toggle          switch between percentage and used / maximum
  resguard status          print the taskbar text
  resguard test-warning    show a test warning
  resguard clear-limits    remove all active limits
  resguard quit            stop
  resguard --version       print the version";

fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RESGUARD_SOCKET") {
        return p.into();
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("resguard.sock")
}

/// Sends a command to the running instance.
fn ask(command: &str) -> Option<String> {
    let mut s = UnixStream::connect(socket_path()).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(command.as_bytes()).ok()?;
    s.shutdown(std::net::Shutdown::Write).ok()?;
    let mut answer = String::new();
    s.read_to_string(&mut answer).ok()?;
    Some(answer)
}

fn serve(listener: UnixListener) {
    for mut s in listener.incoming().flatten() {
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut text = String::new();
        if Read::by_ref(&mut s).take(200).read_to_string(&mut text).is_err() {
            continue;
        }
        let _ = slint::invoke_from_event_loop(move || {
            let mut words = text.split_whitespace();
            let answer = match words.next() {
                Some("open") => {
                    let tab = words.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                    app::handle(tray::Event::Open(tab));
                    String::new()
                }
                Some("toggle") => {
                    app::handle(tray::Event::Toggle);
                    app::status()
                }
                Some("left-click") => {
                    app::left_click();
                    String::new()
                }
                Some("status") => app::status(),
                Some("test-warning") => {
                    app::test_warning();
                    String::new()
                }
                Some("quit") => {
                    app::handle(tray::Event::Quit);
                    String::new()
                }
                _ => "Unknown command".into(),
            };
            let _ = s.write_all(answer.as_bytes());
        });
    }
}

/// Started by hand or from the app menu: let the service run the program, so that updates reach it
/// and the limits for apps do not slow it down. Returns false when there is no such service.
fn hand_to_service(command: &str) -> bool {
    let own_copy = ["RESGUARD_SERVICE", "RESGUARD_SOCKET"].iter().any(|v| std::env::var_os(v).is_some());
    if own_copy || units::run("systemctl", &["--user", "start", "resguard.service"]).is_err() {
        return false;
    }
    (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        ask(command).is_some()
    })
}

/// Without this, winit asks for every mouse movement and key press of the whole desktop after
/// the first window was shown, which wakes the program more than 100 times per second.
struct NoGlobalInput;

impl slint::winit_030::CustomApplicationHandler for NoGlobalInput {
    fn resumed(
        &mut self,
        event_loop: &slint::winit_030::winit::event_loop::ActiveEventLoop,
    ) -> slint::winit_030::EventResult {
        event_loop.listen_device_events(slint::winit_030::winit::event_loop::DeviceEvents::Never);
        slint::winit_030::EventResult::Propagate
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str);
    match first {
        Some("-h" | "--help" | "help") => {
            println!("{HELP}");
            return Ok(());
        }
        Some("-V" | "--version" | "version") => {
            println!("resguard {VERSION}");
            return Ok(());
        }
        Some("clear-limits") => {
            // Used by the service after a stop or crash.
            let keep = args.iter().any(|a| a == "--unless-kept")
                && config::Config::load(&config::Config::path()).is_ok_and(|c| c.limits.keep_on_exit);
            if !keep {
                app::clear_limits(&mut limits::Applied::load());
            }
            return Ok(());
        }
        None | Some("open" | "toggle" | "status" | "test-warning" | "quit") => {}
        Some(other) => return Err(format!("unknown command \"{other}\"\n\n{HELP}")),
    }
    let command = if args.is_empty() { "open".into() } else { args.join(" ") };
    if let Some(answer) = ask(&command) {
        if !answer.is_empty() {
            println!("{answer}");
        }
        return Ok(());
    }
    if !matches!(first, None | Some("open")) {
        return Err("Resguard is not running".into());
    }
    if hand_to_service(&command) {
        return Ok(());
    }

    let path = socket_path();
    let _ = std::fs::remove_file(&path); // left over from a crash: nobody answered above
    let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    // X11 (through XWayland) because Wayland does not let an app choose where a window appears,
    // and the warning belongs under the taskbar.
    let mut events = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
    slint::winit_030::winit::platform::x11::EventLoopBuilderExtX11::with_x11(&mut events);
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_event_loop_builder(events)
        .with_winit_custom_application_handler(NoGlobalInput)
        .with_winit_window_attributes_hook(|a| {
            use slint::winit_030::winit::platform::x11::{WindowAttributesExtX11, WindowType};
            if app::NEXT_IS_TIP.get() {
                // Not managed by GNOME: no focus stealing, no window animation, stays on top.
                a.with_override_redirect(true).with_x11_window_type(vec![WindowType::Notification])
            } else {
                a.with_name("resguard", "resguard")
            }
        })
        .select()
        .map_err(|e| e.to_string())?;

    let tab = args.get(1).and_then(|t| t.parse().ok()).unwrap_or(0);
    app::start((first == Some("open")).then_some(tab))?;
    std::thread::spawn(move || serve(listener));
    let result = slint::run_event_loop_until_quit().map_err(|e| e.to_string());
    let _ = std::fs::remove_file(path);
    result
}

fn main() {
    if let Err(e) = run() {
        eprintln!("resguard: {e}");
        std::process::exit(1);
    }
}
