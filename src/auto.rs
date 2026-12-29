//! Automatic actions: which process is ended when usage stays over a level.
//!
//! Decides only; `App` shows the countdown and carries it out. Protected processes and those of
//! other users are never chosen.

use crate::config::{ActionRule, Actions, When};
use crate::processes::{Id, Process};
use crate::units::glob;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Use of the whole computer in percent, and what it has.
#[derive(Clone, Copy, Debug)]
pub struct Totals {
    pub memory: f64,
    pub processor: f64,
    pub swap: f64,
    pub cores: f64,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub rule: usize,
    pub id: Id,
}

#[derive(Default)]
pub struct Engine {
    /// Over the level since; one process alone, or the computer (`None`).
    since: HashMap<(usize, Option<Id>), Instant>,
    keep: HashMap<Id, Instant>,
    rest_until: Option<Instant>,
}

pub fn is_about_process(w: When) -> bool {
    matches!(w, When::ProcessMemory | When::ProcessProcessor)
}

fn whole(w: When, t: &Totals) -> f64 {
    match w {
        When::Processor => t.processor,
        When::Swap => t.swap,
        _ => t.memory,
    }
}

/// Share of the computer that the process uses, in what the rule is about.
pub fn share(w: When, p: &Process, t: &Totals) -> f64 {
    match w {
        When::Processor | When::ProcessProcessor => p.cores / t.cores.max(1.0) * 100.0,
        _ => p.memory as f64 / t.memory_bytes.max(1) as f64 * 100.0,
    }
}

/// What the level of a rule is compared with.
pub fn usage(w: When, p: &Process, t: &Totals) -> f64 {
    if is_about_process(w) { share(w, p, t) } else { whole(w, t) }
}

fn may_touch(p: &Process, r: &ActionRule, never: &[String], name: &dyn Fn(&Process) -> String) -> bool {
    if p.protected || !p.mine {
        return false;
    }
    let full = name(p);
    let any = |list: &[String]| list.iter().any(|g| glob(g, &p.name) || glob(g, &full));
    !any(never) && (r.programs.is_empty() || any(&r.programs))
}

/// What the rule would choose now, whether the level is reached or not.
pub fn target<'a>(r: &ActionRule, c: &Actions, t: &Totals, list: &'a [Process], skip: &dyn Fn(Id) -> bool, name: &dyn Fn(&Process) -> String) -> Option<&'a Process> {
    // Sorted first: the name needs a file, so it is only read until one fits.
    let mut order: Vec<&Process> = list.iter().filter(|p| !p.protected && p.mine && !skip(p.id) && share(r.when, p, t) > 0.0).collect();
    order.sort_by(|a, b| share(r.when, b, t).total_cmp(&share(r.when, a, t)));
    order.into_iter().find(|p| may_touch(p, r, &c.never, name))
}

impl Engine {
    /// Whether the list of processes is needed for the next step.
    /// `old`: the last list is older than `every`.
    pub fn needs_processes(&self, c: &Actions, t: &Totals, old: bool) -> bool {
        c.rules.iter().any(|r| r.enabled && if is_about_process(r.when) { old } else { whole(r.when, t) >= r.percent })
    }

    /// Time between two looks at all processes for rules about a single one. Often while one is over its level,
    /// otherwise a part of the time that the rule waits anyway.
    pub fn every(&self, c: &Actions) -> Duration {
        let shortest = c.rules.iter().filter(|r| r.enabled && is_about_process(r.when)).map(|r| r.for_secs / 4).min();
        Duration::from_secs(if self.since.is_empty() { shortest.unwrap_or(3).clamp(3, 15) } else { 3 })
    }

    pub fn step(&mut self, now: Instant, c: &Actions, t: &Totals, list: &[Process], name: &dyn Fn(&Process) -> String) -> Option<Choice> {
        self.keep.retain(|_, until| *until > now);
        let mut still = HashMap::new();
        let mut choice = None;
        for (i, r) in c.rules.iter().enumerate().filter(|(_, r)| r.enabled) {
            let wait = Duration::from_secs(r.for_secs);
            let keep = |id: Id| self.keep.contains_key(&id);
            if is_about_process(r.when) {
                let mut over: Vec<&Process> = list.iter().filter(|p| share(r.when, p, t) >= r.percent && !keep(p.id)).collect();
                over.sort_by(|a, b| share(r.when, b, t).total_cmp(&share(r.when, a, t)));
                for p in over.into_iter().filter(|p| may_touch(p, r, &c.never, name)) {
                    let since = *self.since.get(&(i, Some(p.id))).unwrap_or(&now);
                    still.insert((i, Some(p.id)), since);
                    if choice.is_none() && now.duration_since(since) >= wait {
                        choice = Some(Choice { rule: i, id: p.id });
                    }
                }
            } else if whole(r.when, t) >= r.percent {
                let since = *self.since.get(&(i, None)).unwrap_or(&now);
                still.insert((i, None), since);
                if choice.is_none() && now.duration_since(since) >= wait {
                    choice = target(r, c, t, list, &keep, name).map(|p| Choice { rule: i, id: p.id });
                }
            }
        }
        self.since = still;
        choice.filter(|_| self.rest_until.is_none_or(|t| now >= t))
    }

    /// Whether the reason is still there at the end of the countdown.
    pub fn still_needed(&self, c: &Choice, rules: &[ActionRule]) -> bool {
        let about = rules.get(c.rule).filter(|r| r.enabled).map(|r| is_about_process(r.when).then_some(c.id));
        about.is_some_and(|k| self.since.contains_key(&(c.rule, k)))
    }

    pub fn rest(&mut self, now: Instant, c: &Actions) {
        self.rest_until = Some(now + Duration::from_secs(c.rest_secs));
    }

    pub fn keep_running(&mut self, id: Id, now: Instant, c: &Actions) {
        self.keep.insert(id, now + Duration::from_secs(c.keep_minutes * 60));
        self.rest(now, c);
    }

    pub fn reset(&mut self) {
        self.since.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, name: &str, percent: f64) -> Process {
        Process {
            id: Id { pid, start: 1 }, name: name.into(), memory: (percent * 10.0) as u64, cores: percent / 10.0,
            mine: true, ..Process::default()
        }
    }

    fn totals(memory: f64) -> Totals {
        Totals { memory, processor: 0.0, swap: 0.0, cores: 10.0, memory_bytes: 1000 }
    }

    fn rule(when: When, percent: f64, secs: u64) -> ActionRule {
        ActionRule { enabled: true, ..ActionRule::new(when, percent, secs) }
    }

    const NAME: &dyn Fn(&Process) -> String = &|p| p.name.clone();

    #[test]
    fn looks_at_processes_less_often_while_nothing_is_high() {
        let c = Actions { rules: vec![rule(When::ProcessMemory, 50.0, 40)], ..Actions::default() };
        let mut e = Engine::default();
        assert_eq!(e.every(&c).as_secs(), 10);
        assert!(!e.needs_processes(&c, &totals(10.0), false) && e.needs_processes(&c, &totals(10.0), true));
        e.step(Instant::now(), &c, &totals(10.0), &[p(1, "big", 60.0)], NAME);
        assert_eq!(e.every(&c).as_secs(), 3, "often while one is over the level");
        let slow = Actions { rules: vec![rule(When::ProcessProcessor, 70.0, 600)], ..Actions::default() };
        assert_eq!(Engine::default().every(&slow).as_secs(), 15);
    }

    #[test]
    fn ends_the_heaviest_only_when_usage_stays_high() {
        let c = Actions { rules: vec![rule(When::Memory, 90.0, 20)], never: vec!["code*".into()], ..Actions::default() };
        let mut list = vec![p(1, "small", 5.0), p(2, "code", 40.0), p(3, "node", 20.0), p(4, "gnome-shell", 50.0), p(5, "root's", 60.0)];
        list[3].protected = true;
        list[4].mine = false;
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut e = Engine::default();
        assert!(!e.needs_processes(&c, &totals(89.0), true) && e.needs_processes(&c, &totals(95.0), false));
        assert_eq!(e.step(at(0), &c, &totals(95.0), &list, NAME), None);
        assert_eq!(e.step(at(10), &c, &totals(80.0), &list, NAME), None, "a drop starts the time again");
        assert_eq!(e.step(at(20), &c, &totals(95.0), &list, NAME), None);
        let choice = e.step(at(41), &c, &totals(95.0), &list, NAME).unwrap();
        assert_eq!(choice.id.pid, 3, "not protected, not of another user, not in the list of exceptions");
        assert!(e.still_needed(&choice, &c.rules));
        e.keep_running(choice.id, at(41), &c);
        assert_eq!(e.step(at(50), &c, &totals(95.0), &list, NAME), None, "rests after an answer");
        assert_eq!(e.step(at(80), &c, &totals(95.0), &list, NAME).unwrap().id.pid, 1, "the kept one is left alone");
        e.step(at(81), &c, &totals(50.0), &list, NAME);
        assert!(!e.still_needed(&choice, &c.rules));
    }

    #[test]
    fn watches_single_processes_and_chosen_programs() {
        let mut r = rule(When::ProcessProcessor, 50.0, 60);
        r.programs = vec!["python*".into()];
        let c = Actions { rules: vec![r], ..Actions::default() };
        let list = [p(1, "node", 90.0), p(2, "python3", 60.0)];
        let t0 = Instant::now();
        let mut e = Engine::default();
        assert_eq!(e.step(t0, &c, &totals(0.0), &list, NAME), None);
        let later = t0 + Duration::from_secs(60);
        // Another process with the same number starts at zero.
        let mut other = list.clone();
        other[1].id.start = 2;
        assert_eq!(e.step(later, &c, &totals(0.0), &other, NAME), None);
        assert_eq!(e.step(later + Duration::from_secs(60), &c, &totals(0.0), &other, NAME).unwrap().id, other[1].id);
    }

    #[test]
    fn does_nothing_when_switched_off() {
        let c = Actions::default();
        let list = [p(1, "node", 100.0)];
        let mut e = Engine::default();
        for s in [0, 10_000] {
            assert_eq!(e.step(Instant::now() + Duration::from_secs(s), &c, &totals(100.0), &list, NAME), None);
        }
    }
}
