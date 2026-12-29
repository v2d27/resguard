//! Symbols for the taskbar text. They are letters of a small font that `install.sh` adds.

use crate::config::{Kind, Labels, Metric, Panel};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Order as in `tools/make-icons.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Cpu,
    Memory,
    Disk,
    Swap,
    Wait,
}

pub const SIZE: usize = 48;

impl Glyph {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "cpu" => Self::Cpu,
            "memory" => Self::Memory,
            "disk" => Self::Disk,
            "swap" => Self::Swap,
            "wait" => Self::Wait,
            _ => return None,
        })
    }

    /// `None` when the user chose an own text or emoji.
    pub fn of(m: &Metric) -> Option<Self> {
        if !m.icon.is_empty() {
            return Self::named(&m.icon);
        }
        Some(match m.kind {
            Kind::Cpu => Self::Cpu,
            Kind::Memory => Self::Memory,
            Kind::Disk => Self::Disk,
            Kind::Swap => Self::Swap,
            Kind::Io => Self::Wait,
            // Arrows are a part of every font, see `text`.
            Kind::Download | Kind::Upload => return None,
        })
    }

    fn letter(self) -> char {
        char::from_u32(0x10F5A0 + self as u32).expect("private use letter")
    }

    /// Opacity of every pixel.
    pub fn pixels(self) -> &'static [u8; SIZE * SIZE] {
        match self {
            Self::Cpu => include_bytes!("../icons/cpu.alpha"),
            Self::Memory => include_bytes!("../icons/memory.alpha"),
            Self::Disk => include_bytes!("../icons/disk.alpha"),
            Self::Swap => include_bytes!("../icons/swap.alpha"),
            Self::Wait => include_bytes!("../icons/wait.alpha"),
        }
    }
}

pub fn text(m: &Metric) -> String {
    match (Glyph::of(m), m.kind) {
        (Some(g), _) => g.letter().to_string(),
        (None, Kind::Download) if m.icon.is_empty() => "↓".into(),
        (None, Kind::Upload) if m.icon.is_empty() => "↑".into(),
        _ => m.icon.clone(),
    }
}

/// GNOME reads new fonts only when it starts. Until then the names are shown instead.
pub fn font_ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::config::home().join(".local/share"));
        let installed = std::fs::metadata(data.join("fonts/resguard-icons.ttf"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        match (installed, crate::processes::started_at("gnome-shell")) {
            (Some(font), Some(shell)) => font.as_secs_f64() < shell,
            _ => false,
        }
    })
}

pub fn in_use(p: &Panel) -> bool {
    p.labels == Labels::Icons && font_ready()
}
