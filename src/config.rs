//! Every tunable value lives here and is stored in `~/.config/resguard/config.toml`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub panel: Panel,
    pub alerts: Alerts,
    pub checks: Checks,
    pub metrics: Metrics,
    pub limits: Limits,
    pub system: System,
    pub cleanup: Cleanup,
    pub processes: Processes,
    pub services: Services,
    pub history: History,
    pub actions: Actions,
    pub developer: Developer,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct General {
    /// Counts up when existing files need an addition, see `Config::upgrade`.
    pub settings_version: u32,
    /// `auto` (same as Ubuntu), `en` or `vi`.
    pub language: String,
    /// Seconds between two measurements for the taskbar.
    pub refresh_secs: f64,
    /// Seconds between two measurements while the window is open.
    pub window_refresh_secs: f64,
    /// Choices for `refresh_secs` in the taskbar menu.
    pub interval_choices: Vec<u32>,
    /// `dark` or `light`.
    pub theme: String,
    /// Empty: a font that has all letters of the chosen language.
    pub font: String,
    /// Number of bars in the history charts.
    pub history_points: usize,
    /// Rows in the "Top apps" list.
    pub top_apps: usize,
    pub window_width: f32,
    pub window_height: f32,
    /// Show only the symbols of the pages.
    pub sidebar_collapsed: bool,
    /// Ask GitHub once a day for a newer release.
    pub check_updates: bool,
    /// Text to look for in a systemd unit name -> name shown to the user.
    pub app_names: Vec<AppName>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppName {
    pub contains: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Percent,
    Value,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Labels {
    Icons,
    Text,
}

/// What a gesture on the taskbar item does.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Gesture {
    Toggle,
    Open,
    None,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Panel {
    pub format: Format,
    /// `icons` or `text` in front of the numbers.
    pub labels: Labels,
    pub separator: String,
    /// Before a value over its level where the taskbar cannot show colours.
    pub warn_marker: String,
    pub critical_marker: String,
    /// Left click, needs the GNOME helper extension from `packaging/`.
    pub click: Gesture,
    /// Only without the helper extension; with it, every left click counts as `click`.
    pub double_click: Gesture,
    pub middle_click: Gesture,
    pub scroll: Gesture,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Alerts {
    pub enabled: bool,
    pub tooltip: bool,
    pub notification: bool,
    /// Usage must stay over the threshold this long before a warning appears.
    pub hold_secs: u64,
    /// Show the warning again after this time while usage stays high.
    pub repeat_minutes: u64,
    pub visible_secs: u64,
    pub snooze_minutes: u64,
    /// Usage must fall this many points under the threshold to end a warning.
    pub clear_margin: f64,
    /// `top-right`, `top-left`, `bottom-right` or `bottom-left`.
    pub corner: String,
    pub margin_x: i32,
    pub margin_y: i32,
}

/// Warnings about something else than usage.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Checks {
    pub disk_health: bool,
    pub failed_services: bool,
    pub temperature: bool,
    /// °C of the processor.
    pub temperature_limit: f64,
    pub certificates: bool,
    /// Warn so many days before the end.
    pub certificate_days: u32,
    /// Files, folders, and servers like `example.org` or `example.org:8443`.
    pub certificate_list: Vec<String>,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            disk_health: true, failed_services: true, temperature: true, temperature_limit: 95.0,
            certificates: true, certificate_days: 14, certificate_list: vec![],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(transparent)]
pub struct Metrics(pub Vec<Metric>);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cpu,
    Memory,
    Swap,
    Disk,
    /// Share of time that programs wait for the disk (kernel PSI).
    Io,
    /// Traffic of all network cards, as a share of the speed of the line.
    Download,
    Upload,
}

impl Kind {
    pub fn is_network(self) -> bool {
        matches!(self, Self::Download | Self::Upload)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Metric {
    pub kind: Kind,
    /// Short text in the taskbar.
    pub label: String,
    /// Symbol in the taskbar: `cpu`, `memory`, `disk`, `swap`, `wait`, or any own text or emoji.
    /// Empty: the one that fits `kind`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Full name in the window.
    pub name: String,
    /// Mount point, only for `disk`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Speed of the line in Mbit/s, only for `download` and `upload`. 0: the speed of the network card.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub speed: u32,
    pub in_panel: bool,
    #[serde(default = "yes")]
    pub in_overview: bool,
    pub alert: bool,
    pub warn: f64,
    pub critical: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Limits {
    /// How often newly started apps are checked against the rules.
    pub reapply_secs: u64,
    /// Keep the limits active after Resguard quits (until logout).
    pub keep_on_exit: bool,
    pub rules: Vec<Rule>,
    pub presets: Vec<Preset>,
}

/// All values are a percentage of this computer; 100 means "no limit".
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    pub name: String,
    pub help: String,
    /// systemd user units, `*` allowed. Every matching unit gets its own limit.
    pub units: Vec<String>,
    pub enabled: bool,
    pub cpu: u32,
    pub memory_soft: u32,
    pub memory_hard: u32,
    pub swap: u32,
    /// systemd CPUWeight, 100 is normal.
    pub priority: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub cpu: u32,
    pub memory_soft: u32,
    pub memory_hard: u32,
    pub swap: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct System {
    pub settings: Vec<Setting>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    /// A `vm.*` kernel value.
    Sysctl,
    /// Maximum size of the system log, in MB.
    Journal,
    /// Memory pressure (percent) at which Ubuntu closes the heaviest app.
    Oomd,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Setting {
    pub kind: SettingKind,
    /// Kernel key, only for `sysctl`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    pub name: String,
    pub help: String,
    pub unit: String,
    pub min: i64,
    pub max: i64,
    pub recommended: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Cleanup {
    /// What stays of the system log.
    pub keep_log_mb: u64,
    pub actions: Vec<CleanAction>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CleanAction {
    pub name: String,
    pub help: String,
    /// Folders used to show the size, `~` allowed.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Shell command that prints how much is freed instead: bytes, or like `1.5GB`.
    #[serde(default)]
    pub size: String,
    /// Shell command, runs as the logged-in user after a confirmation.
    pub command: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Processes {
    /// Longest list in the window.
    pub rows: usize,
    /// While memory or the processor is over its warning level, suggest this many of the biggest.
    pub suggest_top: usize,
    /// Suggest a process that uses at least this share of the memory.
    pub suggest_memory_percent: f64,
    /// Suggest a process that kept a processor core this busy ...
    pub suggest_core_percent: f64,
    /// ... on average, when it runs for at least this long.
    pub suggest_busy_minutes: f64,
    /// Suggest a process left behind by a terminal command from this size.
    pub suggest_leftover_mb: u64,
    /// After this time an unanswered "End" may be forced.
    pub force_after_secs: u64,
    /// Never suggested and without an "End" button, `*` allowed.
    pub protected: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Services {
    /// Never stopped from the window, because the desktop or the login would end. `*` allowed.
    pub protected: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct History {
    /// Write one line per minute to `~/.local/state/resguard/history`.
    pub enabled: bool,
    pub keep_days: u32,
}

/// What an automatic action looks at.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum When {
    Memory,
    Processor,
    Swap,
    /// One process alone, as a share of the computer.
    ProcessMemory,
    ProcessProcessor,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum What {
    /// Ask the process to end.
    End,
    /// Ask first, force it when it does not react.
    Force,
    /// Stop it without ending it; it can be continued on the Processes page.
    Pause,
    Tell,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Actions {
    pub rules: Vec<ActionRule>,
    /// Time to press "Keep it running" before anything happens.
    pub countdown_secs: u64,
    /// Pause between two actions, so that one can take effect.
    pub rest_secs: u64,
    /// "Keep it running" is respected this long.
    pub keep_minutes: u64,
    /// Never touched, in addition to `processes.protected`. `*` allowed.
    pub never: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ActionRule {
    pub enabled: bool,
    pub when: When,
    pub percent: f64,
    pub for_secs: u64,
    pub what: What,
    /// Only these programs, `*` allowed. Empty: the one that uses the most.
    #[serde(default)]
    pub programs: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Developer {
    pub kinds: Vec<FolderKind>,
    /// Folders that are not searched, `~` allowed.
    pub skip: Vec<String>,
}

/// Folders that a tool creates again.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FolderKind {
    pub name: String,
    pub help: String,
    pub folders: Vec<String>,
    /// One of these must stand beside the folder, `*` allowed. Empty: not checked.
    #[serde(default)]
    pub beside: Vec<String>,
    /// One of these must be in the folder. Empty: not checked.
    #[serde(default)]
    pub inside: Vec<String>,
    /// Without one of these beside it nobody knows what to install again; then it is not chosen by itself.
    #[serde(default)]
    pub recipe: Vec<String>,
}

fn yes() -> bool {
    true
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

impl Default for Services {
    fn default() -> Self {
        Self {
            protected: strings(&[
                "dbus*", "systemd-*", "user@*", "user-runtime-dir@*", "gdm*", "polkit*", "accounts-daemon*", "org.gnome.*",
                "gnome-*", "pipewire*", "wireplumber*", "xdg-*", "gvfs*", "at-spi*", "NetworkManager.service", "resguard*",
            ]),
        }
    }
}

impl Default for History {
    fn default() -> Self {
        Self { enabled: true, keep_days: 30 }
    }
}

impl ActionRule {
    pub fn new(when: When, percent: f64, for_secs: u64) -> Self {
        Self { enabled: false, when, percent, for_secs, what: What::End, programs: vec![] }
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            rules: vec![
                ActionRule::new(When::Memory, 95.0, 20),
                ActionRule::new(When::ProcessMemory, 50.0, 60),
                ActionRule::new(When::ProcessProcessor, 70.0, 600),
            ],
            countdown_secs: 10,
            rest_secs: 30,
            keep_minutes: 30,
            never: vec![],
        }
    }
}

impl Default for Developer {
    fn default() -> Self {
        let k = |name: &str, help: &str, folders: &[&str], beside: &[&str], inside: &[&str], recipe: &[&str]| FolderKind {
            name: name.into(),
            help: help.into(),
            folders: strings(folders),
            beside: strings(beside),
            inside: strings(inside),
            recipe: strings(recipe),
        };
        Self {
            kinds: vec![
                k("Node.js packages", "Folder node_modules. Comes back with npm install.",
                    &["node_modules", "bower_components"], &["package.json", "bower.json"], &[], &[]),
                k("Terraform", "Folder .terraform: providers and modules. Comes back with terraform init.",
                    &[".terraform"], &[], &["providers", "modules", "plugins", "terraform.tfstate"], &[]),
                k("Terragrunt", "Folder .terragrunt-cache. Comes back with the next terragrunt command.",
                    &[".terragrunt-cache"], &[], &[], &[]),
                k("Python environments", "Folders venv and .venv with installed packages. Comes back with pip install.",
                    &["venv", ".venv", "env", ".env"], &[], &["pyvenv.cfg"],
                    &["requirements*.txt", "pyproject.toml", "Pipfile", "setup.py", "setup.cfg", "poetry.lock", "uv.lock", "environment.y*ml"]),
                k("Python cache files", "Made by Python and its test tools, and made again when needed.",
                    &["__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox", ".nox"], &[], &[], &[]),
                k("Rust builds", "Folder target. Comes back with cargo build.",
                    &["target"], &["Cargo.toml"], &[], &[]),
                k("Java and Android builds", "Folders target, build and .gradle of a project. Come back with the next build.",
                    &["target", "build", ".gradle"], &["pom.xml", "build.gradle", "build.gradle.kts"], &[], &[]),
                k("Web build caches", "Made by tools like Next.js, Nuxt, Angular and Turborepo.",
                    &[".next", ".nuxt", ".svelte-kit", ".angular", ".turbo", ".parcel-cache"], &[], &[], &[]),
                k("Cloud deployment builds", "Made by AWS CDK, AWS SAM and Serverless.",
                    &["cdk.out", ".aws-sam", ".serverless"], &[], &[], &[]),
            ],
            skip: vec![],
        }
    }
}

impl Default for Processes {
    fn default() -> Self {
        let protected = [
            "systemd*", "(sd-pam)", "dbus-*", "gnome-shell*", "gnome-session*", "gnome-keyring*", "gsd-*", "gdm*",
            "Xwayland", "mutter*", "pipewire*", "wireplumber", "ibus*", "fcitx*", "xdg-*", "gvfs*", "at-spi*",
            "gnome-terminal-*", "ssh-agent", "gpg-agent",
        ];
        Self {
            rows: 25,
            suggest_top: 3,
            suggest_memory_percent: 6.0,
            suggest_core_percent: 70.0,
            suggest_busy_minutes: 10.0,
            suggest_leftover_mb: 100,
            force_after_secs: 5,
            protected: protected.iter().map(|p| p.to_string()).collect(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        let names = [
            ("google-chrome", "Google Chrome"),
            ("com.google.Chrome", "Google Chrome"),
            ("org.chromium", "Chromium"),
            ("firefox", "Firefox"),
            ("com.microsoft.VSCode", "VS Code"),
            ("docker-", "Docker container"),
            ("clamav-daemon", "ClamAV antivirus"),
            ("org.gnome.Shell", "GNOME desktop"),
            ("gnome-terminal-server", "Terminal windows"),
        ];
        Self {
            settings_version: Config::SETTINGS_VERSION,
            language: "auto".into(),
            refresh_secs: 3.0,
            window_refresh_secs: 2.0,
            interval_choices: vec![1, 2, 3, 5, 10, 30, 60],
            theme: "dark".into(),
            font: String::new(),
            history_points: 60,
            top_apps: 8,
            window_width: 1040.0,
            window_height: 740.0,
            sidebar_collapsed: false,
            check_updates: true,
            app_names: names
                .iter()
                .map(|(c, n)| AppName { contains: c.to_string(), name: n.to_string() })
                .collect(),
        }
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            format: Format::Percent,
            labels: Labels::Icons,
            separator: "   ".into(),
            warn_marker: "!".into(),
            critical_marker: "!!".into(),
            click: Gesture::Toggle,
            double_click: Gesture::Open,
            middle_click: Gesture::Toggle,
            scroll: Gesture::None,
        }
    }
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: true,
            tooltip: true,
            notification: false,
            hold_secs: 6,
            repeat_minutes: 10,
            visible_secs: 15,
            snooze_minutes: 30,
            clear_margin: 3.0,
            corner: "top-right".into(),
            margin_x: 12,
            margin_y: 40,
        }
    }
}

impl Default for Metrics {
    fn default() -> Self {
        let m = |kind, label: &str, name: &str, path: &str, in_panel, warn, critical| Metric {
            kind,
            label: label.into(),
            icon: String::new(),
            name: name.into(),
            path: path.into(),
            speed: 0,
            in_panel,
            in_overview: true,
            alert: true,
            warn,
            critical,
        };
        Self(vec![
            m(Kind::Cpu, "CPU", "Processor", "", true, 85.0, 95.0),
            m(Kind::Memory, "RAM", "Memory", "", true, 80.0, 90.0),
            m(Kind::Disk, "DISK", "Disk space", "/", true, 85.0, 95.0),
            m(Kind::Swap, "SWAP", "Swap", "", false, 60.0, 85.0),
            m(Kind::Io, "WAIT", "Disk waiting", "", false, 40.0, 70.0),
            // A full line is normal during a big download, so nobody is warned without asking for it.
            Metric { alert: false, ..m(Kind::Download, "DOWN", "Download", "", true, 90.0, 98.0) },
            Metric { alert: false, ..m(Kind::Upload, "UP", "Upload", "", true, 90.0, 98.0) },
        ])
    }
}

impl Default for Limits {
    fn default() -> Self {
        let r = |name: &str, help: &str, units: &[&str], cpu, soft, hard, swap, priority| Rule {
            name: name.into(),
            help: help.into(),
            units: units.iter().map(|u| u.to_string()).collect(),
            enabled: false,
            cpu,
            memory_soft: soft,
            memory_hard: hard,
            swap,
            priority,
        };
        let p = |name: &str, cpu, memory_soft, memory_hard, swap| Preset {
            name: name.into(),
            cpu,
            memory_soft,
            memory_hard,
            swap,
        };
        Self {
            reapply_secs: 10,
            keep_on_exit: false,
            rules: vec![
                r(
                    "All apps together",
                    "Keeps a reserve for the desktop, so Ubuntu still responds when apps are busy.",
                    &["app.slice"],
                    85, 75, 85, 60, 100,
                ),
                r(
                    "Web browsers",
                    "Chrome, Chromium and Firefox.",
                    &["app-*google-chrome-*.scope", "app-com.google.Chrome-*.scope", "app-org.chromium.*.scope", "snap.firefox.*", "snap.chromium.*"],
                    60, 40, 50, 30, 100,
                ),
                r(
                    "Code editor",
                    "Visual Studio Code and its extensions.",
                    &["app-*VSCode*.scope", "app-*code*.scope", "snap.code.*"],
                    60, 30, 40, 30, 100,
                ),
                r(
                    "Terminals",
                    "Everything started from a terminal: builds, scripts, command line tools.",
                    &["app-org.gnome.Terminal.slice"],
                    70, 40, 50, 30, 80,
                ),
                r(
                    "Desktop first",
                    "Gives the desktop itself (panel, windows, mouse) more CPU time than the apps.",
                    &["session.slice"],
                    100, 100, 100, 100, 500,
                ),
            ],
            presets: vec![
                p("Relaxed", 95, 85, 95, 100),
                p("Balanced", 85, 75, 85, 60),
                p("Strict", 70, 60, 70, 30),
            ],
        }
    }
}

impl Default for System {
    fn default() -> Self {
        let s = |kind, key: &str, name: &str, help: &str, unit: &str, min, max, recommended| Setting {
            kind,
            key: key.into(),
            name: name.into(),
            help: help.into(),
            unit: unit.into(),
            min,
            max,
            recommended,
        };
        Self {
            settings: vec![
                s(SettingKind::Oomd, "", "Close the heaviest app when memory is stuck",
                    "Ubuntu closes the heaviest app when memory waiting passes this level. Lower reacts earlier.", "%", 10, 90, 40),
                s(SettingKind::Sysctl, "vm.swappiness", "Use of swap",
                    "How eagerly memory is moved to the disk. Lower means less disk traffic.", "", 0, 200, 20),
                s(SettingKind::Sysctl, "vm.watermark_scale_factor", "Free memory reserve",
                    "Higher starts freeing memory earlier, which avoids sudden freezes.", "", 10, 1000, 100),
                s(SettingKind::Sysctl, "vm.dirty_ratio", "Maximum unsaved data",
                    "Share of memory that may wait to be written. Lower avoids long pauses when copying files.", "%", 1, 60, 10),
                s(SettingKind::Sysctl, "vm.dirty_background_ratio", "Start saving data at",
                    "Share of memory at which writing to the disk starts in the background.", "%", 1, 40, 5),
                s(SettingKind::Journal, "", "System log size",
                    "Maximum disk space for the system log. Older entries are removed.", "MB", 50, 10000, 500),
            ],
        }
    }
}

impl Default for Cleanup {
    fn default() -> Self {
        let a = |name: &str, help: &str, paths: &[&str], command: &str| CleanAction {
            name: name.into(),
            help: help.into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            size: String::new(),
            command: command.into(),
        };
        let sized = |name: &str, help: &str, size: String, command: String| CleanAction { size, command, ..a(name, help, &[], "") };
        let docker = |kind: &str| format!("docker system df --format '{{{{.Type}}}} {{{{.Reclaimable}}}}' | sed -n 's/^{kind} //p'");
        // Files of the user that nobody has read or changed for so many days.
        let unused = |places: &str, days: u32| format!("find {places} -xdev -user \"$(id -u)\" -type f -atime +{days} -mtime +{days} -ctime +{days}");
        let count = |find: &str| format!("{find} -printf '%b\\n' 2> /dev/null | awk '{{ s += $1 * 512 }} END {{ printf \"%.0f\", s }}'");
        let remove = |find: &str| format!("{find} -delete 2> /dev/null; true");
        let (temporary, caches) = (unused("/tmp /var/tmp", 10), unused("\"$HOME/.cache\"", 90));
        Self {
            keep_log_mb: 200,
            actions: vec![
                a("Trash", "Deletes the files in the trash for good.", &["~/.local/share/Trash"], "gio trash --empty"),
                a("Picture previews", "Small previews made by the file manager. They are created again when needed.",
                    &["~/.cache/thumbnails"], "rm -rf -- \"$HOME/.cache/thumbnails\""),
                a("npm downloads", "Packages kept by npm. They are downloaded again when needed.",
                    &["~/.npm/_cacache"], "npm cache clean --force"),
                a("Python downloads", "Packages kept by pip. They are downloaded again when needed.",
                    &["~/.cache/pip"], "python3 -m pip cache purge"),
                a("Yarn, pnpm and Bun downloads", "Packages kept by these tools. They are downloaded again when needed.",
                    &["~/.cache/yarn", "~/.local/share/pnpm/store", "~/.bun/install/cache"],
                    "rm -rf -- \"$HOME/.cache/yarn\" \"$HOME/.local/share/pnpm/store\" \"$HOME/.bun/install/cache\""),
                a("uv and Poetry downloads", "Python packages kept by these tools. They are downloaded again when needed.",
                    &["~/.cache/uv", "~/.cache/pypoetry/cache", "~/.cache/pypoetry/artifacts"],
                    "rm -rf -- \"$HOME/.cache/uv\" \"$HOME/.cache/pypoetry/cache\" \"$HOME/.cache/pypoetry/artifacts\""),
                a("Go downloads and builds", "Modules and build results kept by Go. They come back with the next build.",
                    &["~/go/pkg/mod", "~/.cache/go-build"], "go clean -modcache -cache"),
                a("Rust downloads", "Packages kept by Cargo. They are downloaded again when needed.",
                    &["~/.cargo/registry/cache", "~/.cargo/registry/src"],
                    "rm -rf -- \"$HOME/.cargo/registry/cache\" \"$HOME/.cargo/registry/src\""),
                a("Gradle downloads", "Packages kept by Gradle. They are downloaded again when needed.",
                    &["~/.gradle/caches"], "rm -rf -- \"$HOME/.gradle/caches\""),
                a("Unused Docker layers", "Removes image layers without a name that no container uses.",
                    &[], "docker image prune -f"),
                sized("Docker build cache", "Steps kept from building images. The next build takes longer.",
                    docker("Build Cache"), "docker builder prune -f".into()),
                sized("Docker images without a container",
                    "They are downloaded again when needed. Images that you built yourself and did not upload are lost.",
                    docker("Images"), "docker image prune -a -f".into()),
                sized("Stopped Docker containers", "Files inside of them are lost. Volumes, where databases keep their data, stay.",
                    docker("Containers"), "docker container prune -f".into()),
                sized("Old temporary files", "Your own files in /tmp and /var/tmp that nobody has used for 10 days.",
                    count(&temporary), remove(&temporary)),
                sized("Old caches of programs", "Files in ~/.cache that no program has used for 90 days. They are made again when needed.",
                    count(&caches), remove(&caches)),
                a("Browser caches", "Copies of web pages. Passwords, bookmarks and history stay. Close the browser first.",
                    &["~/.cache/google-chrome", "~/.cache/chromium", "~/.cache/mozilla", "~/.cache/BraveSoftware", "~/.cache/microsoft-edge",
                        "~/snap/firefox/common/.cache", "~/snap/chromium/common/.cache"],
                    "for p in chrome chromium firefox brave msedge; do if pgrep -u \"$(id -u)\" -x \"$p\" > /dev/null; then \
echo \"$p is running\" >&2; exit 1; fi; done; cd \"$HOME\" && rm -rf -- .cache/google-chrome .cache/chromium .cache/mozilla \
.cache/BraveSoftware .cache/microsoft-edge snap/firefox/common/.cache snap/chromium/common/.cache"),
            ],
        }
    }
}

impl Config {
    const SETTINGS_VERSION: u32 = 4;

    /// The file holds complete lists, so new entries must be added to files of older versions.
    fn upgrade(&mut self) {
        let version = self.general.settings_version;
        if version < 4 {
            // Added in version 4; before that only files without a version were completed.
            let later = ["Docker images without a container", "Stopped Docker containers", "Old temporary files", "Old caches of programs", "Browser caches"];
            for new in Cleanup::default().actions {
                match self.cleanup.actions.iter_mut().find(|a| a.name == new.name) {
                    Some(a) if a.size.is_empty() && a.paths.is_empty() && a.command == new.command => a.size = new.size,
                    Some(_) => {}
                    None if version < 1 || later.contains(&new.name.as_str()) => self.cleanup.actions.push(new),
                    None => {}
                }
            }
        }
        if self.general.settings_version < 2 {
            for new in Metrics::default().0.into_iter().filter(|m| m.kind.is_network()) {
                if !self.metrics.0.iter().any(|m| m.kind == new.kind) {
                    self.metrics.0.push(new);
                }
            }
        }
        if self.general.settings_version < 3 {
            // Coloured text instead of circles, and less space. Own choices stay.
            let (p, new) = (&mut self.panel, Panel::default());
            for (old, value, new) in [
                ("     ", &mut p.separator, new.separator),
                ("🟠 ", &mut p.warn_marker, new.warn_marker),
                ("🔴 ", &mut p.critical_marker, new.critical_marker),
            ] {
                if value == old {
                    *value = new;
                }
            }
        }
        self.general.settings_version = Self::SETTINGS_VERSION;
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("RESGUARD_CONFIG") {
            return p.into();
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"));
        base.join("resguard/config.toml")
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let known = raw.get("general").and_then(|g| g.get("settings_version")).is_some();
        let mut c: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if !known {
            c.general.settings_version = 0;
        }
        c.upgrade();
        c.fix();
        Ok(c)
    }

    /// Loads the file; writes one with the defaults when there is none.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Self::default();
                c.save(path)?;
                Ok(c)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let text = format!(
            "# Resguard settings. Edit here or in the app; changes are picked up while it runs.\n\
             # The app rewrites this file, so your own comments are not kept. See README.md.\n\n{body}"
        );
        let dir = path.parent().ok_or("invalid config path")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Brings hand-edited values back into a range that cannot harm the session.
    pub fn fix(&mut self) {
        self.general.refresh_secs = self.general.refresh_secs.clamp(0.5, 3600.0);
        self.general.window_refresh_secs = self.general.window_refresh_secs.clamp(0.5, 3600.0);
        self.general.interval_choices.retain(|s| (1..=3600).contains(s));
        self.general.history_points = self.general.history_points.clamp(10, 200);
        self.general.top_apps = self.general.top_apps.clamp(1, 50);
        self.alerts.visible_secs = self.alerts.visible_secs.clamp(2, 600);
        self.alerts.repeat_minutes = self.alerts.repeat_minutes.max(1);
        let c = &mut self.checks;
        c.temperature_limit = if c.temperature_limit.is_finite() { c.temperature_limit.clamp(50.0, 120.0) } else { 95.0 };
        c.certificate_days = c.certificate_days.clamp(1, 365);
        c.certificate_list.truncate(50);
        self.limits.reapply_secs = self.limits.reapply_secs.clamp(2, 3600);
        for m in &mut self.metrics.0 {
            m.speed = m.speed.min(400_000);
            m.warn = m.warn.clamp(1.0, 100.0);
            m.critical = m.critical.clamp(m.warn, 100.0);
        }
        for r in &mut self.limits.rules {
            r.fix();
        }
        self.cleanup.keep_log_mb = self.cleanup.keep_log_mb.clamp(20, 100_000);
        self.history.keep_days = self.history.keep_days.clamp(1, 3650);
        self.actions.rest_secs = self.actions.rest_secs.max(5);
        for r in &mut self.actions.rules {
            r.percent = if r.percent.is_finite() { r.percent.clamp(10.0, 100.0) } else { 100.0 };
            r.for_secs = r.for_secs.clamp(5, 86400);
        }
    }
}

impl Rule {
    pub const MIN: u32 = 10;

    pub fn fix(&mut self) {
        self.cpu = self.cpu.clamp(Self::MIN, 100);
        self.memory_soft = self.memory_soft.clamp(Self::MIN, 100);
        self.memory_hard = self.memory_hard.clamp(self.memory_soft, 100);
        self.swap = self.swap.min(100);
        self.priority = self.priority.clamp(1, 10000);
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_survive_a_round_trip() {
        let c = Config::default();
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), c);
    }

    #[test]
    fn missing_sections_use_defaults_and_bad_values_are_fixed() {
        let c = Config::parse(
            "[general]\nrefresh_secs = 0.0\n[[limits.rules]]\nname='x'\nhelp=''\nunits=[]\nenabled=true\ncpu=0\nmemory_soft=50\nmemory_hard=20\nswap=900\npriority=0\n",
        )
        .unwrap();
        assert_eq!(c.general.refresh_secs, 0.5);
        assert_eq!(c.metrics, Metrics::default());
        let r = &c.limits.rules[0];
        assert_eq!((r.cpu, r.memory_soft, r.memory_hard, r.swap, r.priority), (10, 50, 50, 100, 1));
    }

    #[test]
    fn older_files_get_new_clean_up_entries_once() {
        let old = "[general]\nlanguage='en'\n[[cleanup.actions]]\nname='Trash'\nhelp=''\ncommand='mine'\n";
        let c = Config::parse(old).unwrap();
        assert_eq!(c.cleanup.actions[0].command, "mine", "own changes are kept");
        assert_eq!(c.cleanup.actions.len(), Cleanup::default().actions.len());
        let mut c = c;
        c.cleanup.actions.truncate(1);
        let again = Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(again.cleanup.actions.len(), 1, "removed entries do not come back");
    }

    #[test]
    fn older_files_get_more_to_clean() {
        let old = "[general]\nsettings_version=3\n[[cleanup.actions]]\nname='Docker build cache'\nhelp=''\ncommand='docker builder prune -f'\n";
        let c = Config::parse(old).unwrap();
        let names: Vec<&str> = c.cleanup.actions.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names.len(), 6, "removed ones do not come back: {names:?}");
        assert!(!c.cleanup.actions[0].size.is_empty() && c.cleanup.keep_log_mb == 200);
        assert_eq!(Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap(), c);
    }

    #[test]
    fn older_files_get_the_narrow_taskbar() {
        let c = Config::parse("[general]\nsettings_version=2\n[panel]\nseparator='     '\nwarn_marker='🟠 '\ncritical_marker='X'\n").unwrap();
        assert_eq!((c.panel.separator.as_str(), c.panel.warn_marker.as_str()), ("   ", "!"));
        assert_eq!(c.panel.critical_marker, "X", "own values are kept");
    }

    #[test]
    fn older_files_get_the_network_once() {
        let old = "[general]\nsettings_version=1\n[[metrics]]\nkind='cpu'\nlabel='C'\nname='Mine'\nin_panel=false\nalert=true\nwarn=50\ncritical=60\n";
        let mut c = Config::parse(old).unwrap();
        assert_eq!(c.metrics.0.iter().map(|m| m.kind).collect::<Vec<_>>(), [Kind::Cpu, Kind::Download, Kind::Upload]);
        assert!(c.metrics.0[0].name == "Mine" && !c.metrics.0[0].in_panel, "own values are kept");
        c.metrics.0.pop();
        assert_eq!(Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap().metrics.0.len(), 2, "removed entries do not come back");
    }

    #[test]
    fn limits_and_actions_are_off_by_default() {
        assert!(Config::default().actions.rules.iter().all(|r| !r.enabled));
        assert!(Config::default().limits.rules.iter().all(|r| !r.enabled));
    }
}
