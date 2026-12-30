//! What Resguard warned about and what it did, kept in `~/.local/state/resguard/events.jsonl`.

use crate::act::Act;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Warning,
    Critical,
    /// Something was ended, stopped, removed or changed.
    Action,
    Failed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub time: i64,
    pub what: What,
    pub text: String,
    /// What was run.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// The way back, until it was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Act>,
}

pub struct Events {
    path: PathBuf,
    /// Newest last.
    pub list: VecDeque<Entry>,
    lines: usize,
    /// Entries that were dropped, so that a number means the same entry for ever.
    dropped: usize,
}

const KEEP: usize = 300;

impl Events {
    pub fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let all: Vec<Entry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let lines = text.lines().count();
        Self { path, list: all.into_iter().rev().take(KEEP).rev().collect(), lines, dropped: 0 }
    }

    pub fn add(&mut self, what: What, text: String) {
        self.put(Entry { time: crate::history::now(), what, text, command: String::new(), undo: None });
    }

    pub fn put(&mut self, e: Entry) {
        self.list.push_back(e.clone());
        if self.list.len() > KEEP {
            self.list.pop_front();
            self.dropped += 1;
        }
        if let Err(e) = self.write(&e) {
            eprintln!("resguard: events: {e}");
        }
    }

    fn write(&mut self, e: &Entry) -> std::io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        // Written again from time to time, so that the file does not grow for ever.
        if self.lines >= KEEP * 2 {
            return self.write_all();
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path)?;
        writeln!(f, "{}", serde_json::to_string(e)?)?;
        self.lines += 1;
        Ok(())
    }

    fn write_all(&mut self) -> std::io::Result<()> {
        let text: String = self.list.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
        let new = self.path.with_extension("new");
        std::fs::write(&new, text)?;
        std::fs::rename(new, &self.path)?;
        self.lines = self.list.len();
        Ok(())
    }

    /// Newest first, with their numbers.
    pub fn numbered(&self) -> impl Iterator<Item = (usize, &Entry)> {
        self.list.iter().enumerate().rev().map(|(i, e)| (i + self.dropped, e))
    }

    pub fn get(&self, number: usize) -> Option<&Entry> {
        self.list.get(number.checked_sub(self.dropped)?)
    }

    /// Going back twice makes no sense.
    pub fn undone(&mut self, number: usize) {
        let Some(e) = number.checked_sub(self.dropped).and_then(|i| self.list.get_mut(i)) else { return };
        e.undo = None;
        if let Err(e) = self.write_all() {
            eprintln!("resguard: events: {e}");
        }
    }

    pub fn clear(&mut self) {
        self.dropped += self.list.len();
        self.list.clear();
        self.lines = 0;
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_newest() {
        let dir = std::env::temp_dir().join(format!("resguard-test-events-{}", std::process::id()));
        let path = dir.join("events.jsonl");
        let mut e = Events::load(path.clone());
        for i in 0..KEEP * 2 + 5 {
            e.add(What::Action, format!("no {i}"));
        }
        let again = Events::load(path.clone());
        assert_eq!(again.list, e.list);
        assert_eq!(again.list.back().unwrap().text, format!("no {}", KEEP * 2 + 4));
        assert!(std::fs::read_to_string(&path).unwrap().lines().count() < KEEP * 2);
        let (n, newest) = again.numbered().next().map(|(n, e)| (n, e.text.clone())).unwrap();
        assert_eq!(again.get(n).unwrap().text, newest);
        let back = Act::Firewall { on: false };
        e.put(Entry { time: 1, what: What::Action, text: "on".into(), command: "x".into(), undo: Some(back.clone()) });
        let n = e.numbered().next().unwrap().0;
        assert_eq!(Events::load(path.clone()).list.back().unwrap().undo, Some(back));
        e.add(What::Action, "later".into());
        e.undone(n);
        assert!(e.get(n).is_some_and(|e| e.text == "on" && e.undo.is_none()));
        assert_eq!(Events::load(path.clone()).list, e.list);
        e.clear();
        assert!(e.get(n).is_none());
        assert!(Events::load(path).list.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
