//! The Security page.

use super::actions::split;
use super::performance::{cells, fact, owners_of_ports, table};
use super::{App, first_line, model, post, update_model};
use crate::connections;
use crate::hardware::Socket;
use crate::i18n::{tr, trf};
use crate::security::{self, Certificate, Login, Sudo};
use crate::{Api, CertificateView, Dashboard, Live};
use slint::ComponentHandle;

#[derive(Default)]
pub struct Security {
    logins: Vec<Login>,
    /// Both only with a password on many computers.
    failed: Option<Vec<Login>>,
    sudo: Option<Vec<Sudo>>,
    administrators: Vec<String>,
    ports: Vec<(Socket, String)>,
    firewall: Option<bool>,
    certificates: Option<Vec<Certificate>>,
    looking: bool,
}

/// Until when: only the time on the same day.
fn until(l: &Login) -> String {
    match &l.until {
        None => tr("still on"),
        Some(u) if u.is_empty() => "-".into(),
        Some(u) if u[..10] == l.time[..10] => u[11..].into(),
        Some(u) => u[5..].into(),
    }
}

impl App {
    pub(super) fn open_security(&mut self) {
        std::thread::spawn(|| {
            let (logins, administrators, sudo) = (security::logins(), security::administrators(), security::sudo());
            let (ports, firewall) = (owners_of_ports(), connections::firewall());
            post(move |a| {
                let s = &mut a.security;
                (s.logins, s.administrators, s.ports, s.firewall) = (logins, administrators, ports, firewall);
                // What was shown with the password stays.
                s.sudo = sudo.or(s.sudo.take());
                a.show_security();
            });
        });
        if self.security.certificates.is_none() {
            self.look_for_certificates();
        }
        self.show_security();
    }

    /// Servers can take seconds to answer.
    fn look_for_certificates(&mut self) {
        if self.security.looking {
            return;
        }
        self.security.looking = true;
        let list = self.config.checks.certificate_list.clone();
        std::thread::spawn(move || {
            let r = security::certificates(&list);
            post(move |a| {
                a.security.looking = false;
                if a.config.checks.certificate_list != list {
                    return a.look_for_certificates();
                }
                // Not kept for a window that is gone.
                a.security.certificates = a.window.is_some().then_some(r);
                a.show_security();
            });
        });
    }

    fn read_security(&mut self) {
        let Some(w) = &self.window else { return };
        w.global::<Live>().set_security_asking(true);
        std::thread::spawn(|| {
            let r = security::as_admin();
            post(move |a| {
                let Some(w) = &a.window else { return };
                w.global::<Live>().set_security_asking(false);
                match r {
                    Ok((failed, sudo)) => (a.security.failed, a.security.sudo) = (Some(failed), Some(sudo)),
                    Err(e) => a.say(first_line(&e), true),
                }
                a.show_security();
            });
        });
    }

    pub(super) fn show_security(&self) {
        let (Some(w), s) = (&self.window, &self.security) else { return };
        let live = w.global::<Live>();
        let locked = tr("Needs the password");
        let near = |c: &&Certificate| c.days_left.is_some_and(|d| d <= self.config.checks.certificate_days as i64);
        let found = s.certificates.as_deref().unwrap_or_default();
        let mut facts = vec![
            fact("Firewall", match s.firewall { Some(true) => tr("On"), Some(false) => tr("Off"), None => tr("Not available") }),
            fact("Open to the network", trf("{} ports", &[&s.ports.iter().filter(|(p, _)| p.reachable()).count().to_string()])),
            fact("Administrators", s.administrators.join(", ")),
            fact("Wrong passwords", s.failed.as_ref().map_or(locked.clone(), |f| f.len().to_string())),
            fact("Use of administrator rights", s.sudo.as_ref().map_or(locked, |v| trf("{} in 30 days", &[&v.len().to_string()]))),
            fact("Certificates that run out soon", found.iter().filter(near).count().to_string()),
        ];
        facts[5].level = found.iter().any(|c| near(&c)) as i32;
        update_model(&live.get_security_facts(), facts, |m| live.set_security_facts(m));

        let rows = |v: &[Login]| v.iter().map(|l| {
            let start = l.user == "reboot";
            cells(if start { tr("The computer was started") } else { l.user.clone() }, l.from.as_str(), l.time.as_str(), if start { String::new() } else { until(l) })
        }).collect();
        let mut logins = vec![table("Logins", "", ["Account", "From", "Since", "Until"], rows(&s.logins))];
        if let Some(f) = &s.failed {
            let help = if f.is_empty() { "Nobody typed a wrong password." } else { "Many of them from one address mean that somebody is guessing." };
            logins.insert(0, table("Wrong passwords", help, ["Account", "From", "Time", ""], f.iter().map(|l| cells(l.user.as_str(), l.from.as_str(), l.time.as_str(), "")).collect()));
        }
        live.set_logins(model(logins));
        let used = s.sudo.iter().map(|v| {
            let rows = v.iter().map(|x| cells(x.user.as_str(), x.program.as_str(), x.time.as_str(), if x.refused { tr("Refused") } else { tr("OK") })).collect();
            table("Use of administrator rights", "Only the names of the programs, because the rest of a command can hold a password.", ["Account", "Program", "Time", "Result"], rows)
        });
        live.set_admin_use(model(used.collect()));
        let rows = s.ports.iter().filter(|(p, _)| p.reachable()).map(|(p, who)| cells(p.local.as_str(), who.as_str(), if p.tcp { "TCP" } else { "UDP" }, "")).collect();
        live.set_reachable(model(vec![table("Open to the network", "Other computers can reach these programs when the firewall lets them. A name is only known for your own programs.",
            ["Address", "Program", "Type", ""], rows)]));
        live.set_security_locked(s.sudo.is_none() || s.failed.is_none());
        live.set_certificates_loading(s.looking);
        let views = found.iter().map(|c| CertificateView {
            place: c.place.as_str().into(),
            subject: c.subject.as_str().into(),
            until: c.until.as_str().into(),
            left: match c.days_left { None => tr("Could not be read"), Some(d) if d < 0 => tr("Has run out"), Some(d) => trf("{} days left", &[&d.to_string()]) }.into(),
            level: match c.days_left { Some(d) if d < 0 => 2, _ if near(&c) => 1, _ => 0 },
        }).collect();
        update_model(&live.get_certificates(), views, |m| live.set_certificates(m));
    }
}

pub fn connect(w: &Dashboard) {
    let api = w.global::<Api>();
    api.on_security_read(|| post(App::read_security));
    api.on_certificates_list(|t| post(move |a| {
        a.config.checks.certificate_list = split(&t);
        a.config.fix();
        a.save();
        a.look_for_certificates();
        a.show_all();
        a.show_security();
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_end_of_a_login() {
        let l = |until: Option<&str>| Login { user: "me".into(), from: "tty2".into(), time: "2026-12-30 08:23".into(), until: until.map(String::from) };
        assert_eq!([Some("2026-12-30 09:10"), Some("2026-12-31 01:00"), Some(""), None].map(|u| until(&l(u))), ["09:10", "12-31 01:00", "-", "still on"]);
    }
}
