//! Containers, images and volumes. Asks the `docker` command; memory and processor come straight from the kernel,
//! because `docker stats` needs two seconds each time.

use crate::units::run;
use serde_json::Value;
use std::collections::HashMap;
use std::process::Command;
use std::time::Instant;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `paused`, `created`, `restarting` …
    pub state: String,
    pub status: String,
    pub ports: String,
    pub memory: Option<u64>,
    /// Processor time so far in seconds, and its use since the last look in cores.
    pub cpu_secs: Option<f64>,
    pub cores: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub id: String,
    pub name: String,
    pub size: String,
    pub age: String,
    pub containers: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub name: String,
    pub size: String,
    pub containers: u32,
}

pub fn is_installed() -> bool {
    ["/usr/bin/docker", "/usr/local/bin/docker", "/snap/bin/docker"].iter().any(|p| std::path::Path::new(p).exists())
}

fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().trim().to_string()
}

fn parse_containers(text: &str) -> Vec<Container> {
    let mut v: Vec<Container> = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|v| Container {
        id: field(&v, "ID"),
        name: field(&v, "Names"),
        image: field(&v, "Image"),
        state: field(&v, "State"),
        status: field(&v, "Status"),
        ports: field(&v, "Ports"),
        ..Container::default()
    }).filter(|c| !c.id.is_empty()).collect();
    v.sort_by(|a, b| (a.state != "running", &a.name).cmp(&(b.state != "running", &b.name)));
    v
}

fn read_kernel(c: &mut Container) {
    let read = |file: &str| {
        let places = [format!("/sys/fs/cgroup/system.slice/docker-{}.scope/{file}", c.id), format!("/sys/fs/cgroup/docker/{}/{file}", c.id)];
        places.iter().find_map(|p| std::fs::read_to_string(p).ok())
    };
    let number = |text: &str, key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.trim().parse::<u64>().ok());
    // Like docker stats: without the file cache that can be given back.
    let cache = read("memory.stat").and_then(|t| number(&t, "inactive_file ")).unwrap_or(0);
    let memory = read("memory.current").and_then(|t| t.trim().parse::<u64>().ok()).map(|m| m.saturating_sub(cache));
    let cpu = read("cpu.stat").and_then(|t| number(&t, "usage_usec ")).map(|u| u as f64 / 1e6);
    (c.memory, c.cpu_secs) = (memory, cpu);
}

/// `before` is the last list and when it was read.
pub fn containers(before: Option<(HashMap<String, f64>, Instant)>) -> Result<Vec<Container>, String> {
    let mut v = parse_containers(&run("docker", &["ps", "-a", "--no-trunc", "--format", "{{json .}}"])?);
    for c in v.iter_mut().filter(|c| c.state == "running" || c.state == "paused") {
        read_kernel(c);
        if let (Some((old, at)), Some(now)) = (&before, c.cpu_secs) {
            c.cores = old.get(&c.id).map(|o| (now - o).max(0.0) / at.elapsed().as_secs_f64().max(0.1));
        }
    }
    Ok(v)
}

fn parse_space(text: &str) -> (Vec<Image>, Vec<Volume>) {
    let all: Value = serde_json::from_str(text).unwrap_or_default();
    let list = |k: &str| all[k].as_array().cloned().unwrap_or_default();
    // The number is a text here, "N/A" where nobody knows.
    let count = |v: &Value, k: &str| field(v, k).parse().unwrap_or(0);
    let mut images: Vec<Image> = list("Images").iter().map(|v| {
        let (name, tag) = (field(v, "Repository"), field(v, "Tag"));
        Image {
            id: field(v, "ID"),
            name: match (name.as_str(), tag.as_str()) { ("<none>" | "", _) => String::new(), (_, "<none>" | "") => name, _ => format!("{name}:{tag}") },
            size: field(v, "Size"),
            age: field(v, "CreatedSince"),
            containers: count(v, "Containers"),
        }
    }).collect();
    let mut volumes: Vec<Volume> = list("Volumes").iter()
        .map(|v| Volume { name: field(v, "Name"), size: field(v, "Size"), containers: count(v, "Links") }).collect();
    images.sort_by(|a, b| bytes(&b.size).total_cmp(&bytes(&a.size)));
    volumes.sort_by(|a, b| bytes(&b.size).total_cmp(&bytes(&a.size)));
    (images, volumes)
}

/// `1.2GB`, `340MB`, `12.5kB`
pub fn bytes(size: &str) -> f64 {
    let digits = size.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let factor = match size[digits.len()..].to_ascii_lowercase().as_str() { "kb" => 1e3, "mb" => 1e6, "gb" => 1e9, "tb" => 1e12, _ => 1.0 };
    digits.trim().parse::<f64>().unwrap_or(0.0) * factor
}

/// Docker measures every folder for this: only when somebody looks at it.
pub fn space() -> Result<(Vec<Image>, Vec<Volume>), String> {
    run("docker", &["system", "df", "-v", "--format", "{{json .}}"]).map(|t| parse_space(&t))
}

/// The newest lines, both of the normal and of the error output, in the order of their time.
pub fn log(id: &str) -> Result<String, String> {
    let out = Command::new("docker").args(["logs", "--tail", "300", "--timestamps", id]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let (a, b) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let mut lines: Vec<&str> = a.lines().chain(b.lines()).collect();
    lines.sort_by_key(|l| l.split(' ').next().unwrap_or("").to_string());
    // A single line can be a whole file.
    let short = |l: &&str| {
        let l: String = l.chars().filter(|c| !c.is_control() || *c == '\t').take(600).collect();
        // 2026-12-30T09:53:01.123456789Z
        match l.split_once(' ') { Some((t, rest)) if t.len() > 19 => format!("{} {}  {rest}", &t[..10], &t[11..19]), _ => l }
    };
    Ok(lines.iter().rev().take(300).map(short).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_docker_prints() {
        let t = r#"{"ID":"b1","Names":"old","Image":"web:1","State":"exited","Status":"Exited (1) 2 days ago","Ports":""}
{"ID":"a1","Names":"web","Image":"web:2","State":"running","Status":"Up 3 hours (unhealthy)","Ports":"0.0.0.0:80->80/tcp"}
not json"#;
        let v = parse_containers(t);
        assert_eq!(v.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["web", "old"], "running ones first");
        let t = r#"{"Images":[{"ID":"1","Repository":"<none>","Tag":"<none>","Size":"9MB","Containers":"0"},{"ID":"2","Repository":"web","Tag":"2","Size":"1.2GB","Containers":"3"}],
            "Volumes":[{"Name":"data","Size":"20kB","Links":"1"}],"Containers":null}"#;
        let (i, v) = parse_space(t);
        assert_eq!((i[0].name.as_str(), i[0].containers, i[1].name.as_str()), ("web:2", 3, ""));
        assert_eq!((v[0].name.as_str(), v[0].containers), ("data", 1));
        assert_eq!((bytes("1.5GB"), bytes("N/A"), bytes("0B")), (1.5e9, 0.0, 0.0));
    }
}
