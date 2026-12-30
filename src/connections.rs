//! Connections of the NetworkManager, the firewall of Ubuntu, and tests of the way to another computer.

use crate::units::run;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    /// `ethernet`, `wireless`, `vpn` …
    pub kind: String,
    pub device: String,
    pub active: bool,
}

/// With `-t` a colon in a name is written as `\:`.
fn fields(line: &str) -> Vec<String> {
    let (mut v, mut now, mut chars) = (vec![], String::new(), line.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => now.extend(chars.next()),
            ':' => v.push(std::mem::take(&mut now)),
            c => now.push(c),
        }
    }
    v.push(now);
    v
}

fn parse(text: &str) -> Vec<Connection> {
    let mut v: Vec<Connection> = text.lines().filter_map(|l| {
        let [id, kind, device, state, name] = <[String; 5]>::try_from(fields(l)).ok()?;
        let kind = kind.rsplit('-').next()?.to_string();
        // Bridges of Docker and the like belong to other programs.
        let mine = ["ethernet", "wireless", "vpn", "wireguard", "gsm", "cdma", "bluetooth", "pppoe"].contains(&kind.as_str());
        mine.then(|| Connection { id, name, kind, device, active: state == "activated" || state == "activating" })
    }).collect();
    v.sort_by(|a, b| (!a.active, a.name.to_lowercase()).cmp(&(!b.active, b.name.to_lowercase())));
    v
}

pub fn list() -> Vec<Connection> {
    run("nmcli", &["-t", "-f", "UUID,TYPE,DEVICE,STATE,NAME", "connection", "show"]).map(|t| parse(&t)).unwrap_or_default()
}

/// `None` when Ubuntu's firewall is not installed.
pub fn firewall() -> Option<bool> {
    let text = std::fs::read_to_string("/etc/ufw/ufw.conf").ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix("ENABLED=")).map(|v| v.trim_matches('"').eq_ignore_ascii_case("yes"))
}

/// Name or address, without anything a program could take for an option.
pub fn is_host(h: &str) -> bool {
    !h.is_empty() && h.len() < 254 && !h.starts_with(['-', '.']) && h.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:_".contains(&b))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub number: u32,
    /// Empty: it does not answer, which is normal for many routers.
    pub host: String,
    pub lost: f64,
    pub ms: f64,
}

fn parse_mtr(text: &str) -> Vec<Hop> {
    let all: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    all.pointer("/report/hubs").and_then(|h| h.as_array()).into_iter().flatten().map(|h| Hop {
        number: h["count"].as_u64().or_else(|| h["count"].as_str()?.parse().ok()).unwrap_or(0) as u32,
        host: h["host"].as_str().filter(|h| *h != "???").unwrap_or("").into(),
        lost: h["Loss%"].as_f64().unwrap_or(0.0),
        ms: h["Avg"].as_f64().unwrap_or(0.0),
    }).collect()
}

/// ` 2:  10.0.0.1      1.234ms reached`
fn parse_tracepath(text: &str) -> Vec<Hop> {
    let mut v: Vec<Hop> = vec![];
    for l in text.lines() {
        let Some((number, rest)) = l.split_once(':') else { continue };
        let Ok(number) = number.trim().parse() else { continue };
        let w: Vec<&str> = rest.split_whitespace().collect();
        let ms = w.iter().find_map(|x| x.strip_suffix("ms")?.parse().ok());
        // The first line only tells the packet size, and a hop can be asked twice.
        if w.first() == Some(&"[LOCALHOST]") || v.last().is_some_and(|h| h.number == number) {
            continue;
        }
        let host = if ms.is_some() { w.first().copied().unwrap_or("") } else { "" };
        v.push(Hop { number, host: host.into(), lost: if ms.is_some() { 0.0 } else { 100.0 }, ms: ms.unwrap_or(0.0) });
    }
    v
}

/// Every computer on the way to `host`.
pub fn trace(host: &str) -> Result<Vec<Hop>, String> {
    let hops = match run("mtr", &["-n", "-r", "-c", "3", "-i", "0.5", "-m", "20", "--json", host]) {
        Ok(t) => parse_mtr(&t),
        Err(_) => parse_tracepath(&run("tracepath", &["-n", "-m", "20", host])?),
    };
    Ok(hops)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Port {
    /// Milliseconds.
    Open(f64),
    Refused,
    NoAnswer,
    UnknownName,
}

pub fn try_port(host: &str, port: u16) -> Port {
    let Some(address) = (host.trim_matches(['[', ']']), port).to_socket_addrs().ok().and_then(|mut a| a.next()) else { return Port::UnknownName };
    let t = Instant::now();
    match TcpStream::connect_timeout(&address, Duration::from_secs(4)) {
        Ok(_) => Port::Open(t.elapsed().as_secs_f64() * 1000.0),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => Port::Refused,
        Err(_) => Port::NoAnswer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_connections() {
        let v = parse("a1:802-11-wireless::: Cafe\\: free\nb2:802-3-ethernet:eno1:activated:Wired\nc3:bridge:docker0:activated:docker0\nd4:vpn:::Work\n");
        assert_eq!(v.iter().map(|c| (c.name.as_str(), c.kind.as_str(), c.active)).collect::<Vec<_>>(),
            [("Wired", "ethernet", true), (" Cafe: free", "wireless", false), ("Work", "vpn", false)]);
    }

    #[test]
    fn reads_the_way() {
        let t = r#"{"report":{"hubs":[{"count":1,"host":"10.0.0.1","Loss%":0.0,"Avg":1.5},{"count":2,"host":"???","Loss%":100.0,"Avg":0.0}]}}"#;
        let v = parse_mtr(t);
        assert_eq!((v[0].host.as_str(), v[0].ms, v[1].host.as_str()), ("10.0.0.1", 1.5, ""));
        let v = parse_tracepath(" 1?: [LOCALHOST]     pmtu 1500\n 1:  10.0.0.1     1.234ms \n 1:  10.0.0.1  1.1ms \n 2:  no reply\n 3:  1.1.1.1   9.5ms reached\n     Resume: pmtu 1500\n");
        assert_eq!(v.iter().map(|h| (h.number, h.host.as_str())).collect::<Vec<_>>(), [(1, "10.0.0.1"), (2, ""), (3, "1.1.1.1")]);
    }

    #[test]
    fn a_host_is_never_an_option() {
        assert!(is_host("example.org") && is_host("fe80::1") && is_host("my_nas"));
        assert!(!is_host("-c") && !is_host("a b") && !is_host("") && !is_host("a;b") && !is_host("$(x)"));
    }

    #[test]
    fn tries_a_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(matches!(try_port("127.0.0.1", port), Port::Open(_)));
        drop(l);
        assert_eq!(try_port("127.0.0.1", port), Port::Refused);
    }
}
