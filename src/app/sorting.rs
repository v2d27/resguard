//! Order of the tables: a click on a heading sorts by that column, another click turns the order around.

use super::{App, post};
use crate::{Api, Dashboard, Live, SortView};
use slint::ComponentHandle;
use std::cmp::Ordering;

/// Same numbers as in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// The order that the page has by itself.
    Usual = -1,
    Name,
    Duration,
    Memory,
    Processor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Order {
    pub column: Column,
    /// Smallest first.
    pub up: bool,
}

impl Order {
    const fn new(column: Column) -> Self {
        Self { column, up: matches!(column, Column::Name) }
    }

    fn press(&mut self, column: Column) {
        *self = if self.column == column { Self { up: !self.up, ..*self } } else { Self::new(column) };
    }

    fn turn(self, o: Ordering) -> Ordering {
        if self.up { o } else { o.reverse() }
    }

    pub fn texts(self, a: &str, b: &str) -> Ordering {
        self.turn(a.to_lowercase().cmp(&b.to_lowercase()))
    }

    /// Unknown values are last in both directions.
    pub fn numbers(self, a: Option<f64>, b: Option<f64>) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => self.turn(a.total_cmp(&b)),
            (a, b) => b.is_some().cmp(&a.is_some()),
        }
    }

    fn view(self) -> SortView {
        SortView { column: self.column as i32, up: self.up }
    }
}

pub struct Orders {
    pub apps: Order,
    pub processes: Order,
    pub services: Order,
}

impl Default for Orders {
    fn default() -> Self {
        Self { apps: Order::new(Column::Memory), processes: Order::new(Column::Memory), services: Order::new(Column::Usual) }
    }
}

impl App {
    pub(super) fn show_orders(&self) {
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        live.set_sort_apps(self.orders.apps.view());
        live.set_sort_processes(self.orders.processes.view());
        live.set_sort_services(self.orders.services.view());
    }
}

pub fn connect(w: &Dashboard) {
    w.global::<Api>().on_sort(|table, column| {
        let column = match column {
            0 => Column::Name,
            1 => Column::Duration,
            2 => Column::Memory,
            _ => Column::Processor,
        };
        // Later: the heading that was pressed changes.
        post(move |a| {
            let o = &mut a.orders;
            [&mut o.apps, &mut o.processes, &mut o.services][table.clamp(0, 2) as usize].press(column);
            a.show_orders();
            a.show_services();
            a.show_live();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_click_turns_the_order_around() {
        let mut o = Orders::default().processes;
        o.press(Column::Duration);
        assert_eq!(o, Order { column: Column::Duration, up: false }, "the longest first");
        o.press(Column::Duration);
        assert!(o.up);
        o.press(Column::Name);
        assert_eq!(o, Order { column: Column::Name, up: true }, "A to Z first");
    }

    #[test]
    fn unknown_values_are_always_last() {
        for up in [false, true] {
            let o = Order { column: Column::Duration, up };
            let mut v = [None, Some(3.0), None, Some(5.0)];
            v.sort_by(|a, b| o.numbers(*a, *b));
            assert_eq!(v, if up { [Some(3.0), Some(5.0), None, None] } else { [Some(5.0), Some(3.0), None, None] });
        }
        assert_eq!(Order::new(Column::Name).texts("apt", "Bash"), Ordering::Less);
    }
}
