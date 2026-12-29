//! The taskbar item: a small bar chart icon, the usage text and a menu.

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
    Snooze,
    /// Seconds between two measurements.
    Interval(u32),
    /// The menu was opened or closed.
    Menu(bool),
    Quit,
}

#[derive(Clone, PartialEq)]
pub struct Tray {
    pub label: String,
    pub bars: Vec<(f64, Level)>,
    /// Symbol of the first value; without it the bars are drawn.
    pub picture: Option<Glyph>,
    /// One line per metric in the menu.
    pub lines: Vec<String>,
    pub toggle_text: String,
    pub snooze_text: String,
    pub interval: f64,
    pub intervals: Vec<u32>,
    /// Makes the menu change together with the language.
    pub vietnamese: bool,
    pub double_click: Gesture,
    pub middle_click: Gesture,
    pub scroll: Gesture,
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

fn symbol(g: Glyph) -> Icon {
    // White like the text of the taskbar.
    let data = g.pixels().iter().flat_map(|a| [*a, 255, 255, 255]).collect();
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
        vec![self.picture.map_or_else(|| icon(&self.bars), symbol)]
    }
    fn icon_accessible_desc(&self) -> String {
        trf("Resource usage: {}", &[&self.label])
    }
    fn x_ayatana_label(&self) -> String {
        self.label.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Resguard".into(), description: self.lines.join("\n"), ..Default::default() }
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
    fn menu_open(&mut self) {
        send(Event::Menu(true));
    }
    fn menu_close(&mut self) {
        send(Event::Menu(false));
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut m: Vec<MenuItem<Self>> = self.lines.iter().map(|l| item(l, Event::Open(0))).collect();
        m.push(MenuItem::Separator);
        m.push(item(&self.toggle_text, Event::Toggle));
        m.push(item(&tr("Open dashboard"), Event::Open(0)));
        m.push(item(&tr("End a process…"), Event::Open(6)));
        m.push(item(&tr("Limit apps…"), Event::Open(1)));
        m.push(item(&self.snooze_text, Event::Snooze));
        let choices = self.intervals.iter().map(|&s| {
            CheckmarkItem {
                label: trf("{} seconds", &[&s.to_string()]),
                checked: self.interval == s as f64,
                activate: Box::new(move |_, _| send(Event::Interval(s))),
                ..Default::default()
            }
            .into()
        });
        m.push(Submenu { label: tr("Measure every"), submenu: choices.collect(), ..Default::default() }.into());
        m.push(MenuItem::Separator);
        m.push(item(&tr("Quit Resguard"), Event::Quit));
        m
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
