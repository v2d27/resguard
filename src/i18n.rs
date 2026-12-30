//! English and Vietnamese texts. The window and this code share one translation file.
//!
//! Texts from the config file go through [`tr`] as well: the default ones are translated,
//! texts written by the user are shown as they are.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

const PO: &str = include_str!("../translations/vi/LC_MESSAGES/resguard.po");
static VIETNAMESE: AtomicBool = AtomicBool::new(false);
static CATALOG: OnceLock<HashMap<String, String>> = OnceLock::new();

fn quoted(line: &str, key: &str) -> Option<String> {
    let s = line.strip_prefix(key)?.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some(s.replace("\\n", "\n").replace("\\\"", "\""))
}

fn parse(po: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut id = None;
    for line in po.lines() {
        if let Some(s) = quoted(line, "msgid ") {
            id = Some(s);
        } else if let (Some(s), Some(i)) = (quoted(line, "msgstr "), id.take_if(|_| line.starts_with("msgstr "))) {
            map.insert(i, s);
        }
    }
    map
}

/// `auto` follows the language of Ubuntu.
pub fn is_vietnamese(setting: &str) -> bool {
    match setting {
        "vi" => true,
        "en" => false,
        _ => ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .is_some_and(|v| v.starts_with("vi")),
    }
}

/// Slint knows its translations only after a window was created, so this is called again then.
pub fn select(setting: &str) {
    let vi = is_vietnamese(setting);
    VIETNAMESE.store(vi, Ordering::Relaxed);
    let _ = slint::select_bundled_translation(if vi { "vi" } else { "en" });
}

pub fn active() -> bool {
    VIETNAMESE.load(Ordering::Relaxed)
}

pub fn tr(text: &str) -> String {
    if active()
        && let Some(t) = CATALOG.get_or_init(|| parse(PO)).get(text) {
            return t.clone();
        }
    text.to_string()
}

/// Translates and fills the `{}` places in order.
pub fn trf(text: &str, values: &[&str]) -> String {
    fill(&tr(text), values)
}

fn fill(text: &str, values: &[&str]) -> String {
    let mut parts = text.split("{}");
    let mut out = parts.next().unwrap_or("").to_string();
    for (i, p) in parts.enumerate() {
        out += values.get(i).copied().unwrap_or("");
        out += p;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// Text literals directly after `start` in source code.
    fn literals(source: &str, start: &str) -> Vec<String> {
        source
            .split(start)
            .skip(1)
            .filter_map(|rest| {
                let mut out = String::new();
                let mut chars = rest.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => return Some(out),
                        '\\' => match chars.next()? {
                            'n' => out.push('\n'),
                            c => out.push(c),
                        },
                        c => out.push(c),
                    }
                }
                None
            })
            .collect()
    }

    #[test]
    fn everything_has_a_vietnamese_text() {
        let map = parse(PO);
        let mut texts = vec![];
        // All files, so that a new one cannot be forgotten.
        let read = |folder: &str, kind: &str| -> Vec<String> {
            let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
            let files = std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path());
            files.filter(|f| f.extension().is_some_and(|e| e == kind) && !f.ends_with("i18n.rs")).map(|f| std::fs::read_to_string(f).unwrap()).collect()
        };
        for ui in &read("ui", "slint") {
            texts.extend(literals(ui, "@tr(\""));
        }
        for code in read("src", "rs").iter().chain(&read("src/app", "rs")) {
            let code = code.split("#[cfg(test)]").next().unwrap();
            for start in ["tr(\"", "trf(\"", "fact(\"", "alarm(\""] {
                texts.extend(literals(code, start));
            }
            // Headings of tables and names of lines are translated by the functions that get them.
            let lines: Vec<&str> = code.lines().collect();
            for (i, l) in lines.iter().enumerate().filter(|(_, l)| ["table(", "chart(", "&[(\"", "[\""].iter().any(|m| l.contains(m)) && !l.contains("fn ")) {
                let after = if l.trim_end().ends_with(',') { lines.get(i + 1).copied().unwrap_or("") } else { "" };
                texts.extend([*l, after].iter().flat_map(|l| l.split('"').skip(1).step_by(2)).filter(|t| {
                    !["Package id", "Tctl", "Tdie", "NOT in sudoers", "JanFebMarAprMayJunJulAugSepOctNovDec", "Avg", "Loss%", "NotAuthorized", "Resguard", "ShowItems", "ManagedOOMMemoryPressureLimit", "Cargo.toml", "Pipfile", "GetManagedObjects", "RequiredBy", "Requires", "WantedBy", "Wants"].contains(t) && t.starts_with(|c: char| c.is_uppercase()) && t.contains(|c: char| c.is_lowercase())
                }).map(String::from));
            }
        }
        texts.sort();
        texts.dedup();
        assert!(texts.len() > 100, "the search found only {} texts", texts.len());
        let c = Config::default();
        texts.extend(c.metrics.0.iter().flat_map(|m| [m.name.clone(), m.label.clone()]));
        texts.extend(c.limits.rules.iter().flat_map(|r| [r.name.clone(), r.help.clone()]));
        texts.extend(c.limits.presets.iter().map(|p| p.name.clone()));
        texts.extend(c.system.settings.iter().flat_map(|s| [s.name.clone(), s.help.clone()]));
        texts.extend(c.cleanup.actions.iter().flat_map(|a| [a.name.clone(), a.help.clone()]));
        texts.extend(crate::cleaning::TASKS.iter().flat_map(|t| [t.name.into(), t.help.into()]));
        texts.extend(c.developer.kinds.iter().flat_map(|k| [k.name.clone(), k.help.clone()]));
        let missing: Vec<_> = texts.iter().filter(|t| map.get(*t).is_none_or(|v| v.is_empty())).collect();
        assert!(missing.is_empty(), "not translated: {missing:#?}");
        for (en, vi) in &map {
            assert_eq!(en.matches("{}").count(), vi.matches("{}").count(), "places differ: {en}");
        }
    }

    #[test]
    fn fills_values_in_order() {
        assert_eq!(fill("{} of {} GB", &["1", "2"]), "1 of 2 GB");
        assert!(is_vietnamese("vi") && !is_vietnamese("en"));
    }
}
