//! The parts of the Processes page beyond the simple list: details, tree, control, export.

use super::charts::{self, Points, Unit};
use super::performance::{cells, fact, table};
use super::{App, duration, model, post, update_model};
use crate::act::Act;
use crate::events::What;
use crate::hardware;
use crate::history::now;
use crate::i18n::{tr, trf};
use crate::processes::{self as ps, Id, Process};
use crate::sample::{size, small_size};
use crate::{Api, Dashboard, Live};
use slint::ComponentHandle;
use std::collections::VecDeque;

#[derive(Default)]
pub struct Opened {
    pub all_users: bool,
    pub tree: bool,
    /// Rows beyond the usual number.
    pub more: usize,
    id: Option<Id>,
    /// Time, processor and memory use in percent.
    trail: VecDeque<(i64, f32, f32)>,
}

impl Opened {
    pub fn back_to_list(&self) -> Self {
        Self { all_users: self.all_users, tree: self.tree, ..Self::default() }
    }
}

fn state(c: char) -> String {
    match c {
        'R' => tr("Working"),
        'S' | 'I' => tr("Waiting for something to do"),
        'D' => tr("Waiting for the disk"),
        'T' | 't' => tr("Paused"),
        'Z' => tr("Ended, but its parent has not noticed (zombie)"),
        c => c.to_string(),
    }
}

impl App {
    pub(super) fn process_count(&self) -> String {
        let n = |c: &[char]| self.processes.iter().filter(|p| c.contains(&p.state)).count();
        let mut t = trf("{} processes, {} working now", &[&self.processes.len().to_string(), &n(&['R']).to_string()]);
        for (c, text) in [('T', "{} paused"), ('Z', "{} zombies")] {
            if n(&[c]) > 0 {
                t += &format!(", {}", trf(text, &[&n(&[c]).to_string()]));
            }
        }
        t
    }

    fn open_process(&mut self, pid: i32) {
        self.opened.trail.clear();
        self.opened.id = self.processes.iter().find(|p| p.id.pid == pid).map(|p| p.id);
        self.show_process();
    }

    fn opened_process(&self) -> Option<&Process> {
        let id = self.opened.id?;
        self.processes.iter().find(|p| p.id == id)
    }

    /// Called with every measurement while the page is open.
    pub(super) fn show_process(&mut self) {
        let Some(id) = self.opened.id else { return };
        let (cores, total) = (self.sampler.cores, self.sampler.mem_total.max(1));
        let found = self.opened_process().cloned().zip(ps::details(id));
        let Some((p, d)) = found else {
            self.opened.id = None;
            if let Some(w) = &self.window {
                w.global::<Live>().set_process_open(0);
            }
            return self.say(&tr("The process has ended."), false);
        };
        let trail = &mut self.opened.trail;
        trail.push_back((now(), (p.cores / cores * 100.0) as f32, (p.memory as f64 / total as f64 * 100.0) as f32));
        if trail.len() > 150 {
            trail.pop_front();
        }
        let points = Points {
            times: trail.iter().map(|t| t.0).collect(),
            names: vec![tr("Processor"), tr("Memory")],
            values: vec![trail.iter().map(|t| t.1).collect(), trail.iter().map(|t| t.2).collect()],
        };
        let Some(w) = &self.window else { return };
        let live = w.global::<Live>();
        let unknown = |v: Option<u64>| v.map_or(tr("Not available"), |v| small_size(v as f64));
        let shown = |s: &str| if s.is_empty() { tr("Not available") } else { s.to_string() };
        let parent = std::fs::read_to_string(format!("/proc/{}/comm", p.parent)).unwrap_or_default();
        let facts = vec![
            fact("State", state(p.state)),
            fact("Memory", size(p.memory as f64)),
            fact("Processor", format!("{:.1}%", p.cores / cores * 100.0)),
            fact("Running for", duration(p.age_secs)),
            fact("User", ps::user_name(p.uid)),
            fact("Started by", format!("{} ({})", parent.trim(), p.parent)),
            fact("Threads", p.threads.to_string()),
            fact("Open files", if d.readable { (d.open_files.len() + d.sockets.len()).to_string() } else { tr("Not available") }),
            fact("Virtual memory", size(d.virtual_bytes as f64)),
            fact("Read from disk", unknown(d.read)),
            fact("Written to disk", unknown(d.written)),
            fact("Priority", d.nice.to_string()),
            fact("Program", shown(&d.program)),
            fact("Folder", shown(&d.folder)),
        ];
        let mut tables = vec![];
        let list = |v: &[String]| -> Vec<_> { v.iter().take(100).map(|s| cells(s.as_str(), "", "", "")).collect() };
        if !d.command.is_empty() {
            tables.push(table("Command", "May contain passwords: look at it before you share it.", ["", "", "", ""], list(std::slice::from_ref(&d.command))));
        }
        if !d.sockets.is_empty() {
            let all = hardware::sockets();
            let rows: Vec<_> = all.iter().filter(|s| d.sockets.contains(&s.inode)).take(50)
                .map(|s| cells(s.local.as_str(), if s.state == "LISTEN" { "" } else { &s.remote }, s.state.replace('_', " ").to_lowercase(), if s.tcp { "TCP" } else { "UDP" })).collect();
            if !rows.is_empty() {
                tables.push(table("Connections", "", ["Here", "Other side", "State", "Type"], rows));
            }
        }
        if !d.open_files.is_empty() {
            tables.push(table("Files it has open", "", ["File", "", "", ""], list(&d.open_files)));
        }
        if !d.environment.is_empty() {
            tables.push(table("Environment", "Only the names. The values may be passwords, so they are not shown.", ["Name", "", "", ""], list(&d.environment)));
        }
        live.set_process(self.process_view(&p, 0));
        update_model(&live.get_process_facts(), facts.clone(), |m| live.set_process_facts(m));
        let chart = charts::view(20, tr("Share of this computer"), points, Unit::Percent, None);
        update_model(&live.get_process_charts(), vec![chart], |m| live.set_process_charts(m));
        update_model(&live.get_process_tables(), tables, |m| live.set_process_tables(m));
        let copy: Vec<String> = facts.iter().map(|f| format!("{}: {}", f.name, f.value)).collect();
        live.set_process_command(format!("{} ({})\n{}\n", ps::full_name(&p), p.id.pid, copy.join("\n")).into());
        live.set_process_paused(p.state == 'T');
        live.set_process_nice(d.nice);
        live.set_process_cores(d.cores as i32);
        live.set_cores_max(cores as i32);
        live.set_process_open(p.id.pid);
    }

    fn control_process(&mut self, what: &str, v: i32) {
        let Some(p) = self.opened_process().filter(|p| !p.protected).cloned() else { return };
        let name = ps::full_name(&p);
        let (result, done) = match what {
            "pause" => (ps::signal(p.id, libc::SIGSTOP), trf("{} is paused.", &[&name])),
            "continue" => (ps::signal(p.id, libc::SIGCONT), trf("{} goes on.", &[&name])),
            "nice" => (ps::set_nice(p.id, v.clamp(0, 19)), trf("Priority of {} changed.", &[&name])),
            "cores" => (ps::set_cores(p.id, v.max(1) as usize), trf("{} may use {} cores.", &[&name, &v.to_string()])),
            "signal" => {
                let Some((s, n)) = ps::SIGNALS.get(v as usize) else { return };
                (ps::signal(p.id, *n), trf("{} sent to {}.", &[s, &name]))
            }
            _ => return,
        };
        match result {
            Ok(()) => {
                self.say(&done, false);
                let (pid, start) = (p.id.pid, p.id.start);
                let undo = match what {
                    "pause" => Some(Act::Continue { pid, start, name }),
                    "continue" => Some(Act::Pause { pid, start, name }),
                    _ => None,
                };
                self.record(What::Action, done, String::new(), undo);
            }
            Err(e) => self.say(&format!("{name}: {e}"), true),
        }
        self.read_processes();
        self.show_process();
    }

    fn export_processes(&mut self) {
        let q = |s: String| format!("\"{}\"", s.replace('"', "\"\""));
        let mut text = "pid,parent,user,name,state,threads,memory_bytes,processor_percent,seconds\n".to_string();
        for p in &self.processes {
            text += &format!("{},{},{},{},{},{},{},{:.1},{:.0}\n", p.id.pid, p.parent, q(ps::user_name(p.uid)), q(ps::full_name(p)),
                p.state, p.threads, p.memory, p.cores / self.sampler.cores * 100.0, p.age_secs);
        }
        self.export("processes", "csv", move |path| std::fs::write(path, text).map_err(|e| e.to_string()));
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    w.global::<Live>().set_signals(model(ps::SIGNALS.iter().map(|(n, _)| (*n).into()).collect()));
    let again = |f: fn(&mut App, i32)| move |v| post(move |a| {
        f(a, v);
        a.read_processes();
        a.show_live();
    });
    api.on_process_scope(again(|a, v| a.opened.all_users = v == 1));
    api.on_process_tree(again(|a, v| a.opened.tree = v == 1));
    api.on_process_more(|| post(|a| {
        a.opened.more += 50;
        a.show_live();
    }));
    api.on_process_open(|pid| post(move |a| a.open_process(pid)));
    api.on_process_do(|what, v| post(move |a| a.control_process(&what, v)));
    api.on_export_processes(|| post(App::export_processes));
}
