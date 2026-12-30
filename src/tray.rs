//! The taskbar item: a small bar chart icon, the usage text and a menu.

use crate::app::minutes_text;
use crate::config::Gesture;
use crate::icons::{Glyph, SIZE};
use crate::sample::Level;
use ksni::blocking::{Handle, TrayMethods};
use crate::i18n::{tr, trf};
use ksni::menu::{CheckmarkItem, StandardItem, Submenu};
use ksni::{Icon, MenuItem, Orientation};

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Toggle,
    Open(i32),
    /// No warnings for so many minutes; 0 turns them on again.
    Silence(u64),
    /// Seconds between two measurements.
    Interval(u32),
    /// Show or hide one value in the taskbar.
    Panel(usize, bool),
    Quit,
}

#[derive(Clone, PartialEq)]
pub struct Tray {
    pub label: String,
    pub bars: Vec<(f64, Level)>,
    /// Symbol of the first value; without it the bars are drawn.
    pub picture: Option<(Glyph, Level)>,
    pub toggle_text: String,
    /// `Silent until 17:30`, or empty.
    pub silent: String,
    /// Choices in minutes.
    pub silences: Vec<u64>,
    /// All values, and whether the taskbar shows them.
    pub values: Vec<(String, bool)>,
    pub interval: f64,
    pub intervals: Vec<u32>,
    /// Makes the menu change together with the language.
    pub vietnamese: bool,
    pub double_click: Gesture,
    pub middle_click: Gesture,
    pub scroll: Gesture,
}

impl Tray {
    pub fn same_besides_text(&self, other: &Self) -> bool {
        *self == Tray { label: self.label.clone(), ..other.clone() }
    }
}

fn send(e: Event) {
    let _ = slint::invoke_from_event_loop(move || crate::app::handle(e));
}

fn gesture(g: Gesture) {
    if let Some(e) = event_of(g) {
        send(e);
    }
}

pub fn event_of(g: Gesture) -> Option<Event> {
    match g {
        Gesture::Toggle => Some(Event::Toggle),
        Gesture::Open => Some(Event::Open(0)),
        Gesture::None => None,
    }
}

fn color(l: Level) -> [u8; 4] {
    match l {
        Level::Ok => [255, 0x3e, 0xcf, 0x8e],
        Level::Warn => [255, 0xff, 0xb4, 0x3d],
        Level::Critical => [255, 0xff, 0x6b, 0x6b],
    }
}

fn symbol(g: Glyph, l: Level) -> Icon {
    // Like the text next to it: white, or the colour of the level.
    let [_, red, green, blue] = if l == Level::Ok { [255; 4] } else { color(l) };
    let data = g.pixels().iter().flat_map(|a| [*a, red, green, blue]).collect();
    Icon { width: SIZE as i32, height: SIZE as i32, data }
}

/// Vertical bars, one per metric in the taskbar.
fn icon(bars: &[(f64, Level)]) -> Icon {
    const S: usize = 48;
    let mut data = vec![0u8; S * S * 4];
    let n = bars.len().max(1);
    let slot = S / n;
    for (i, (percent, l)) in bars.iter().enumerate() {
        let filled = (percent / 100.0 * S as f64).round() as usize;
        for y in 0..S {
            let c = if S - y <= filled.max(4) { color(*l) } else { [110, 0xc8, 0xcc, 0xd6] };
            for x in i * slot + 1..(i + 1) * slot - 3.min(slot / 3) {
                data[(y * S + x) * 4..][..4].copy_from_slice(&c);
            }
        }
    }
    Icon { width: S as i32, height: S as i32, data }
}

fn item(label: &str, e: Event) -> MenuItem<Tray> {
    StandardItem {
        label: label.replace('_', "__"),
        activate: Box::new(move |_, _| send(e.clone())),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "resguard".into()
    }
    fn title(&self) -> String {
        "Resguard".into()
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.picture.map_or_else(|| icon(&self.bars), |(g, l)| symbol(g, l))]
    }
    fn icon_accessible_desc(&self) -> String {
        trf("Resource usage: {}", &[&crate::sample::without_signs(&self.label)])
    }
    fn x_ayatana_label(&self) -> String {
        self.label.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Resguard".into(), /* no text: it would be sent to the desktop with every change */ ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        gesture(self.double_click);
    }
    fn secondary_activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        gesture(self.middle_click);
    }
    fn scroll(&mut self, _delta: i32, _o: Orientation, _token: Option<String>) {
        gesture(self.scroll);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let choices = self.intervals.iter().map(|&s| {
            CheckmarkItem {
                label: trf("{} seconds", &[&s.to_string()]),
                checked: self.interval == s as f64,
                activate: Box::new(move |_, _| send(Event::Interval(s))),
                ..Default::default()
            }
            .into()
        });
        let silence = if self.silent.is_empty() {
            let choices = self.silences.iter().map(|&m| item(&minutes_text(m), Event::Silence(m))).collect();
            Submenu { label: tr("Silence warnings"), submenu: choices, ..Default::default() }.into()
        } else {
            item(&format!("{} ({})", tr("Turn warnings on again"), self.silent), Event::Silence(0))
        };
        let every = trf("Measure every {} seconds", &[&self.interval.to_string()]);
        let values = self.values.iter().enumerate().map(|(i, (name, on))| {
            let on = *on;
            CheckmarkItem {
                label: name.replace('_', "__"),
                checked: on,
                activate: Box::new(move |_, _| send(Event::Panel(i, !on))),
                ..Default::default()
            }
            .into()
        });
        let values = Submenu { label: tr("Show in the taskbar"), submenu: values.collect(), ..Default::default() };
        // Pages first, then what changes the taskbar. No numbers: they are in the taskbar already.
        vec![
            item(&tr("Open Resguard"), Event::Open(0)),
            item(&tr("Processes"), Event::Open(6)),
            item(&tr("Limits"), Event::Open(1)),
            item(&tr("Free disk space"), Event::Open(4)),
            MenuItem::Separator,
            silence,
            values.into(),
            Submenu { label: every, submenu: choices.collect(), ..Default::default() }.into(),
            item(&self.toggle_text, Event::Toggle),
            MenuItem::Separator,
            item(&tr("Quit Resguard"), Event::Quit),
        ]
    }
}

pub fn start(t: Tray) -> Result<Handle<Tray>, String> {
    t.assume_sni_available(true).spawn().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_works_for_any_number_of_bars() {
        for n in 0..=20 {
            let i = icon(&vec![(50.0, Level::Ok); n]);
            assert_eq!(i.data.len(), 48 * 48 * 4);
        }
    }
}
