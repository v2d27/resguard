//! Lines, scales and the values under the mouse.

use super::model;
use crate::history::{clock, date_and_clock, local};
use crate::i18n::tr;
use crate::sample;
use crate::{ChartView, Series};
use slint::{Model, ModelRc, SharedString};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Percent,
    /// Bytes per second.
    Speed,
}

/// Nothing was measured here.
pub const GAP: f32 = -1.0;

#[derive(Clone, Default)]
pub struct Points {
    pub times: Vec<i64>,
    pub names: Vec<String>,
    pub values: Vec<Vec<f32>>,
}

thread_local! {
    /// Separate from `App`, because the window asks while it draws.
    static SHOWN: RefCell<HashMap<i32, (Points, Unit)>> = RefCell::new(HashMap::new());
}

pub fn text(v: f32, unit: Unit) -> String {
    match unit {
        Unit::Percent if v < 10.0 && v > 0.0 => format!("{v:.1}%"),
        Unit::Percent => format!("{v:.0}%"),
        Unit::Speed => format!("{}/s", sample::small_size(v as f64)),
    }
}

/// Path commands. Gaps interrupt the line.
pub fn outline(values: &ModelRc<f32>, w: f32, h: f32, top: f32, filled: bool) -> SharedString {
    let v: Vec<f32> = values.iter().collect();
    line(&v, w, h, top, filled).into()
}

fn line(v: &[f32], w: f32, h: f32, top: f32, filled: bool) -> String {
    let step = w / (v.len().max(2) - 1) as f32;
    // Half of the line would be cut off at the edges.
    let y = |x: f32| (h * (1.0 - x / top.max(0.001))).clamp(1.0, (h - 1.0).max(1.0));
    let mut out = String::new();
    let mut i = 0;
    while i < v.len() {
        if v[i] < 0.0 {
            i += 1;
            continue;
        }
        let end = v[i..].iter().position(|x| *x < 0.0).map_or(v.len(), |n| i + n);
        // One single point still needs a width to be seen.
        let last = if end - i == 1 { (i as f32 * step + 2.0).min(w) } else { (end - 1) as f32 * step };
        let first = if end - i == 1 { last - 2.0 } else { i as f32 * step };
        let mut command = 'M';
        if filled {
            let _ = write!(out, "M {first:.1} {h:.1} ");
            command = 'L';
        }
        for (k, x) in v[i..end].iter().enumerate() {
            let _ = write!(out, "{command} {:.1} {:.1} ", first + k as f32 * step, y(*x));
            command = 'L';
        }
        if end - i == 1 {
            let _ = write!(out, "L {last:.1} {:.1} ", y(v[i]));
        }
        if filled {
            let _ = write!(out, "L {last:.1} {h:.1} Z ");
        }
        i = end;
    }
    out
}

/// Remembers the points for the mouse.
pub fn keep(id: i32, p: Points, unit: Unit) {
    SHOWN.with_borrow_mut(|s| s.insert(id, (p, unit)));
}

pub fn point(id: i32, i: i32) -> SharedString {
    SHOWN.with_borrow(|s| {
        let Some((p, unit)) = s.get(&id) else { return String::new() };
        let i = i.max(0) as usize;
        let Some(time) = p.times.get(i).filter(|t| **t > 0) else { return String::new() };
        let values: Vec<String> = p
            .names
            .iter()
            .zip(&p.values)
            .filter_map(|(n, v)| v.get(i).filter(|x| **x >= 0.0).map(|x| format!("{n}  {}", text(*x, *unit))))
            .collect();
        if values.is_empty() {
            return String::new();
        }
        let long = p.times.last().zip(p.times.iter().find(|t| **t > 0)).is_some_and(|(b, a)| b - a > 86400);
        let seconds = p.times.last().zip(p.times.iter().find(|t| **t > 0)).is_some_and(|(b, a)| b - a < 1800);
        let when = match (long, seconds) {
            (true, _) => date_and_clock(*time),
            (_, true) => format!("{}:{:02}", clock(*time), local(*time)[5]),
            _ => clock(*time),
        };
        format!("{when}\n{}", values.join("\n"))
    })
    .into()
}

/// The next round number, so that the scale does not jump with every value.
pub fn round_up(v: f32) -> f32 {
    let mut unit = 1024.0;
    while v > unit * 500.0 {
        unit *= 1024.0;
    }
    [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0].iter().map(|n| n * unit).find(|n| v <= *n).unwrap_or(unit * 1024.0)
}

/// Builds the chart with its scale, and the average and highest value of the first line.
pub fn view(id: i32, heading: String, p: Points, unit: Unit, levels: Option<(f64, f64)>) -> ChartView {
    let known = |v: &Vec<f32>| v.iter().copied().filter(|x| *x >= 0.0).collect::<Vec<_>>();
    let highest = p.values.iter().flat_map(known).fold(0.0, f32::max);
    let top = match unit { Unit::Percent => 100.0, Unit::Speed => round_up(highest.max(10.0 * 1024.0)) };
    let series: Vec<Series> = p
        .names
        .iter()
        .zip(&p.values)
        .map(|(n, v)| Series {
            name: n.into(),
            now: v.last().filter(|x| **x >= 0.0).map(|x| text(*x, unit)).unwrap_or_default().into(),
            values: model(v.clone()),
        })
        .collect();
    let first = p.values.first().map(known).unwrap_or_default();
    let note = if first.is_empty() {
        tr("Nothing measured in this time yet.")
    } else {
        let average = first.iter().sum::<f32>() / first.len() as f32;
        let peak = first.iter().copied().fold(0.0, f32::max);
        crate::i18n::trf("{}: average {}, highest {}", &[&p.names[0], &text(average, unit), &text(peak, unit)])
    };
    let from = p.times.iter().find(|t| **t > 0).copied().unwrap_or(0);
    let to = p.times.last().copied().unwrap_or(0);
    let stamp = |t: i64| match t {
        0 => String::new(),
        t if to - from > 86400 => date_and_clock(t),
        t => clock(t),
    };
    let (warn, critical) = levels.unwrap_or((0.0, 0.0));
    let view = ChartView {
        id,
        heading: heading.into(),
        note: note.into(),
        series: model(series),
        top,
        top_text: text(top, unit).into(),
        middle_text: text(top / 2.0, unit).into(),
        warn: warn as f32,
        critical: critical as f32,
        from: stamp(from).into(),
        to: stamp(to).into(),
    };
    keep(id, p, unit);
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_lines_with_gaps() {
        assert_eq!(line(&[0.0, 50.0, 100.0], 20.0, 100.0, 100.0, false), "M 0.0 99.0 L 10.0 50.0 L 20.0 1.0 ");
        assert_eq!(line(&[50.0, 50.0, GAP, 50.0, 50.0], 40.0, 100.0, 100.0, false).matches('M').count(), 2);
        assert_eq!(line(&[50.0, 50.0], 10.0, 100.0, 100.0, true), "M 0.0 100.0 L 0.0 50.0 L 10.0 50.0 L 10.0 100.0 Z ");
        assert!(line(&[GAP, GAP], 10.0, 100.0, 100.0, true).is_empty() && line(&[], 10.0, 10.0, 100.0, false).is_empty());
        assert_eq!(line(&[GAP, GAP, 50.0], 20.0, 100.0, 100.0, false), "M 18.0 50.0 L 20.0 50.0 ");
    }

    #[test]
    fn scale_uses_round_numbers() {
        assert_eq!(round_up(0.0), 1024.0);
        assert_eq!(round_up(1500.0), 2048.0);
        assert_eq!(round_up(501.0 * 1024.0), 1048576.0);
        assert_eq!(round_up(30.0 * 1048576.0), 50.0 * 1048576.0);
    }

    #[test]
    fn tells_the_values_under_the_mouse() {
        let t = 1_700_000_040;
        let p = Points { times: vec![0, t, t + 2], names: vec!["User".into(), "System".into()], values: vec![vec![GAP, 12.0, 14.0], vec![GAP, 3.0, 4.0]] };
        view(7, "x".into(), p, Unit::Percent, None);
        assert!(point(7, 1).ends_with("\nUser  12%\nSystem  3.0%"));
        assert_eq!((point(7, 0), point(7, 9), point(8, 0)), ("".into(), "".into(), "".into()));
    }
}
