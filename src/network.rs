//! How much goes through the network cards now, and how much they could carry.

use std::collections::HashMap;
use std::fs::read_to_string;
use std::time::{Duration, Instant};

/// Bytes per second of one Mbit/s.
pub const MBIT: f64 = 125_000.0;
/// The speed of a card changes with the cable or the router, so it is asked again after this time.
const ASK_AGAIN: Duration = Duration::from_secs(60);

/// Real connections: traffic of containers and VPNs passes one of these as well and would count twice.
pub fn is_hardware(interface: &str) -> bool {
    std::path::Path::new("/sys/class/net").join(interface).join("device").exists()
}

/// Remembers which devices are real ones, so that `/sys` is not asked about each of them at every measurement.
#[derive(Default)]
pub struct Known(HashMap<String, bool>);

impl Known {
    pub fn check(&mut self, name: &str, ask: impl Fn(&str) -> bool) -> bool {
        if let Some(&k) = self.0.get(name) {
            return k;
        }
        // Containers come and go with new names all the time.
        if self.0.len() >= 200 {
            self.0.clear();
        }
        let k = ask(name);
        self.0.insert(name.to_string(), k);
        k
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Card {
    name: String,
    received: u64,
    sent: u64,
}

#[derive(Default)]
pub struct Network {
    known: Known,
    cards: Vec<Card>,
    at: Option<Instant>,
    /// Bytes per second.
    pub received: f64,
    pub sent: f64,
    line: Option<f64>,
    asked: Option<Instant>,
}

impl Network {
    pub fn read(&mut self) {
        let text = read_to_string("/proc/net/dev").unwrap_or_default();
        let cards = parse(&text, |n| self.known.check(n, is_hardware));
        let now = Instant::now();
        let secs = self.at.map_or(0.0, |t| now.duration_since(t).as_secs_f64());
        (self.received, self.sent) = rates(&self.cards, &cards, secs);
        if !self.cards.iter().map(|c| &c.name).eq(cards.iter().map(|c| &c.name)) {
            self.asked = None;
        }
        (self.cards, self.at) = (cards, Some(now));
    }

    /// Bytes per second of the fastest connected card. Wi-Fi cards do not tell their speed.
    pub fn line(&mut self) -> Option<f64> {
        if self.asked.is_none_or(|t| t.elapsed() >= ASK_AGAIN) {
            self.asked = Some(Instant::now());
            self.line = self.cards.iter().filter_map(|c| link_speed(&c.name)).reduce(f64::max).map(|m| m * MBIT);
        }
        self.line
    }
}

/// In Mbit/s; nothing for a card without a cable.
fn link_speed(card: &str) -> Option<f64> {
    let text = read_to_string(format!("/sys/class/net/{card}/speed")).ok()?;
    text.trim().parse().ok().filter(|m| *m > 0.0)
}

fn parse(text: &str, mut wanted: impl FnMut(&str) -> bool) -> Vec<Card> {
    let card = |l: &str| {
        let (name, rest) = l.split_once(':')?;
        let name = name.trim();
        if !wanted(name) {
            return None;
        }
        let mut v = rest.split_whitespace();
        Some(Card { name: name.into(), received: v.next()?.parse().ok()?, sent: v.nth(7)?.parse().ok()? })
    };
    text.lines().filter_map(card).collect()
}

/// Card by card: one that was just plugged in must not count with everything it ever carried.
fn rates(old: &[Card], new: &[Card], secs: f64) -> (f64, f64) {
    let (mut received, mut sent) = (0, 0);
    for n in new {
        if let Some(o) = old.iter().find(|o| o.name == n.name) {
            received += n.received.saturating_sub(o.received);
            sent += n.sent.saturating_sub(o.sent);
        }
    }
    let secs = secs.max(0.05);
    (received as f64 / secs, sent as f64 / secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Inter-| x\n face |bytes\n    lo: 9 1 0 0 0 0 0 0 9 1 0 0 0 0 0 0\n  eno1: 1000 2 3 4 0 0 0 0 200 5 6 7 0 0 0 0\n";

    #[test]
    fn counts_only_wanted_cards() {
        assert_eq!(parse(TEXT, |n| n == "eno1"), [Card { name: "eno1".into(), received: 1000, sent: 200 }]);
    }

    #[test]
    fn a_new_card_or_a_reset_is_not_a_peak() {
        let c = |name: &str, received, sent| Card { name: name.into(), received, sent };
        let old = [c("eno1", 1000, 200)];
        assert_eq!(rates(&old, &[c("eno1", 3000, 400), c("usb0", 5_000_000, 5_000_000)], 2.0), (1000.0, 100.0));
        assert_eq!(rates(&old, &[c("eno1", 10, 5)], 2.0), (0.0, 0.0), "counters start again after a reset");
        assert_eq!(rates(&[], &old, 0.0), (0.0, 0.0));
    }

    #[test]
    fn devices_are_asked_once() {
        let asked = std::cell::Cell::new(0);
        let ask = |n: &str| {
            asked.set(asked.get() + 1);
            n == "sda"
        };
        let mut k = Known::default();
        assert!(k.check("sda", ask) && k.check("sda", ask) && !k.check("sda1", ask) && !k.check("sda1", ask));
        assert_eq!(asked.get(), 2);
        for i in 0..1000 {
            k.check(&format!("veth{i}"), ask);
        }
        assert!(k.0.len() <= 200, "does not grow for ever");
    }
}
