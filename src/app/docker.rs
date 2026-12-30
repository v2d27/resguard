//! The Docker page: containers with their logs, images and volumes.

use super::performance::fact;
use super::{App, first_line, post, update_model};
use crate::act::Act;
use crate::docker::{self, Container, Image, Volume};
use crate::i18n::{tr, trf};
use crate::sample::size;
use crate::{Api, ContainerView, Dashboard, ImageView, Live};
use slint::ComponentHandle;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Docker {
    list: Vec<Container>,
    at: Option<Instant>,
    loading: bool,
    /// 0 containers, 1 images, 2 volumes
    part: i32,
    space: Option<(Vec<Image>, Vec<Volume>)>,
    measuring: bool,
    /// Id of the opened container.
    open: Option<String>,
}

/// Docker writes a program of its own for every look, so not with every measurement.
const EVERY: Duration = Duration::from_secs(10);

impl App {
    pub(super) fn load_docker(&mut self, now: bool) {
        let d = &mut self.docker;
        if now {
            d.space = None;
        }
        if d.part > 0 && d.space.is_none() && !d.measuring {
            d.measuring = true;
            std::thread::spawn(|| {
                let r = docker::space();
                post(move |a| {
                    a.docker.measuring = false;
                    a.docker.space = Some(r.unwrap_or_else(|e| {
                        a.say(first_line(&e), true);
                        Default::default()
                    }));
                    a.show_docker();
                });
            });
        }
        if d.loading || !now && d.at.is_some_and(|t| t.elapsed() < EVERY) {
            return self.show_docker();
        }
        d.loading = true;
        let before = d.at.map(|t| (d.list.iter().filter_map(|c| Some((c.id.clone(), c.cpu_secs?))).collect(), t));
        std::thread::spawn(move || {
            let r = docker::containers(before);
            post(move |a| {
                (a.docker.loading, a.docker.at) = (false, Some(Instant::now()));
                let problem = r.as_ref().err().map(|e| first_line(e).to_string()).unwrap_or_default();
                a.docker.list = r.unwrap_or_default();
                if let Some(w) = &a.window {
                    w.global::<Live>().set_docker_problem(problem.into());
                }
                a.show_docker();
            });
        });
        self.show_docker();
    }

    fn container_view(&self, c: &Container) -> ContainerView {
        let running = c.state == "running";
        let ill = c.status.contains("unhealthy") || c.state == "restarting" || c.state == "dead";
        ContainerView {
            id: c.id.as_str().into(),
            name: c.name.as_str().into(),
            image: c.image.as_str().into(),
            state: match c.state.as_str() {
                "running" if ill => tr("Has a problem"),
                "running" => tr("Running"),
                "paused" => tr("Paused"),
                "exited" | "created" | "dead" => tr("Not running"),
                other => other.to_string(),
            }
            .into(),
            level: if ill { 2 } else { 0 },
            running,
            paused: c.state == "paused",
            memory: c.memory.map(|m| size(m as f64)).unwrap_or_default().into(),
            cpu: c.cores.map(|v| format!("{:.0}%", v / self.sampler.cores * 100.0)).unwrap_or_default().into(),
        }
    }

    pub(super) fn show_docker(&self) {
        let Some(w) = self.window.as_ref().filter(|_| self.tab() == Some(12)) else { return };
        let (live, d) = (w.global::<Live>(), &self.docker);
        live.set_docker_loading(d.at.is_none() || d.part > 0 && d.space.is_none());
        update_model(&live.get_containers(), d.list.iter().take(300).map(|c| self.container_view(c)).collect(), |m| live.set_containers(m));
        let views = match (&d.space, d.part) {
            (Some((images, _)), 1) => images.iter().take(500).map(|i| ImageView {
                id: i.id.as_str().into(),
                name: if i.name.is_empty() { tr("Without a name") } else { i.name.clone() }.into(),
                detail: if i.containers > 0 { trf("Used by {} containers", &[&i.containers.to_string()]) } else { tr("Not used by a container") }.into(),
                size: i.size.as_str().into(),
                age: i.age.as_str().into(),
                free: i.containers == 0,
            }).collect(),
            (Some((_, volumes)), 2) => volumes.iter().take(500).map(|v| ImageView {
                id: "".into(),
                name: v.name.as_str().into(),
                detail: if v.containers > 0 { trf("Used by {} containers", &[&v.containers.to_string()]) } else { tr("Not used by a container") }.into(),
                size: v.size.as_str().into(),
                age: "".into(),
                free: false,
            }).collect(),
            _ => vec![],
        };
        update_model(&live.get_images(), views, |m| live.set_images(m));
        let Some(c) = d.open.as_ref().and_then(|id| d.list.iter().find(|c| c.id == *id)) else {
            return live.set_container_open(false);
        };
        let ports = if c.ports.is_empty() { "-".to_string() } else { c.ports.clone() };
        let facts = vec![
            fact("State", c.status.as_str()),
            fact("Image", c.image.as_str()),
            fact("Ports", ports),
            fact("Memory", c.memory.map_or("-".into(), |m| size(m as f64))),
            fact("Processor", c.cores.map_or("-".into(), |v| format!("{:.1}%", v / self.sampler.cores * 100.0))),
            fact("Processor time", c.cpu_secs.map_or("-".into(), |s| format!("{s:.0} s"))),
        ];
        live.set_container(self.container_view(c));
        update_model(&live.get_container_facts(), facts, |m| live.set_container_facts(m));
        live.set_container_open(true);
    }

    fn load_container_log(&self) {
        let (Some(w), Some(id)) = (&self.window, self.docker.open.clone()) else { return };
        w.global::<Live>().set_container_log(tr("Loading…").into());
        std::thread::spawn(move || {
            let text = match docker::log(&id) {
                Ok(t) if t.is_empty() => tr("Nothing was written."),
                Ok(t) | Err(t) => t,
            };
            post(move |a| {
                if let Some(w) = a.window.as_ref().filter(|_| a.docker.open == Some(id)) {
                    w.global::<Live>().set_container_log(text.into());
                }
            });
        });
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    w.set_has_docker(docker::is_installed());
    api.on_docker_part(|i| post(move |a| {
        a.docker.part = i;
        a.load_docker(false);
    }));
    api.on_docker_again(|| post(|a| {
        a.load_docker(true);
        a.load_container_log();
    }));
    api.on_container_open(|id| post(move |a| {
        a.docker.open = Some(id.to_string()).filter(|i| !i.is_empty());
        a.load_container_log();
        a.show_docker();
    }));
    api.on_container_do(|verb, id| post(move |a| {
        if let Some(c) = a.docker.list.iter().find(|c| c.id == *id) {
            let act = Act::Container { verb: verb.into(), id: c.id.clone(), name: c.name.clone() };
            a.propose(act);
        }
    }));
    api.on_image_remove(|id| post(move |a| {
        let images = a.docker.space.as_ref().map(|s| &s.0);
        if let Some(i) = images.and_then(|v| v.iter().find(|i| i.id == *id && i.containers == 0)) {
            let name = if i.name.is_empty() { i.id.chars().take(19).collect() } else { i.name.clone() };
            let act = Act::RemoveImage { id: i.id.clone(), name };
            a.propose(act);
        }
    }));
}
