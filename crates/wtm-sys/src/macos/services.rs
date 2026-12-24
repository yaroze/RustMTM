//! launchd: its services, starting and stopping them, and whether they may
//! start.
//!
//! A service is known by its label. System services come first, then the
//! user's own; changing a system one needs root.

use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceState {
    Stopped,
    StartPending,
    StopPending,
    Running,
    ContinuePending,
    PausePending,
    Paused,
    Unknown(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartType {
    Boot,
    System,
    Automatic,
    Manual,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceEntry {
    pub name: String,
    pub display_name: String,
    pub state: ServiceState,
    /// 0 when not running.
    pub pid: u32,
    pub start_type: Option<StartType>,
    pub binary_path: Option<String>,
    pub account: Option<String>,
}

impl ServiceEntry {
    /// Windows' service host group; launchd has none.
    pub fn group(&self) -> Option<&str> {
        None
    }
}

fn launchctl(args: &[&str]) -> Result<String> {
    let failed = |source| Error::Os {
        call: "launchctl",
        source,
    };
    let output = Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(failed)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    // SAFETY: always succeeds.
    let root = unsafe { libc::geteuid() } == 0;
    // launchctl says "Not privileged", "Operation not permitted" or only a
    // number, depending on the command.
    let denied =
        why.contains("ermitted") || why.contains("rivileged") || why.contains("Input/output");
    let kind = if denied && !root {
        std::io::ErrorKind::PermissionDenied
    } else {
        std::io::ErrorKind::Other
    };
    Err(failed(std::io::Error::new(kind, why)))
}

/// Where services live: the system, then the signed-in user's desktop.
fn domains() -> [String; 2] {
    // SAFETY: always succeeds.
    let uid = unsafe { libc::getuid() };
    ["system".into(), format!("gui/{uid}")]
}

/// (label, PID) of the services in what `launchctl print <domain>` says.
fn parse_services(text: &str) -> Vec<(String, u32)> {
    text.lines()
        .skip_while(|l| l.trim() != "services = {")
        .skip(1)
        .take_while(|l| l.trim() != "}")
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            // The last exit status.
            words.next()?;
            Some((words.next()?.to_owned(), pid))
        })
        .collect()
}

/// The labels `launchctl print-disabled <domain>` lists as disabled.
fn parse_disabled(text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(|l| l.trim().split_once(" => "))
        .filter(|(_, state)| matches!(*state, "disabled" | "true"))
        .map(|(label, _)| label.trim_matches('"').to_owned())
        .collect()
}

/// The labels that may not start: `system`'s, or the signed-in user's.
pub fn disabled(system: bool) -> HashSet<String> {
    launchctl(&["print-disabled", &domains()[usize::from(!system)]])
        .map(|t| parse_disabled(&t))
        .unwrap_or_default()
}

/// Lets a job start from the next login (or boot) on, or not. It need not be
/// loaded now.
pub fn set_enabled(label: &str, system: bool, enabled: bool) -> Result<()> {
    if label.is_empty() || label.contains(['/', ' ']) {
        return Err(Error::errno("launchctl", libc::EINVAL));
    }
    let verb = if enabled { "enable" } else { "disable" };
    let domain = &domains()[usize::from(!system)];
    launchctl(&[verb, &format!("{domain}/{label}")]).map(drop)
}

/// Makes launchd load the system service in the property list `file`, now
/// and at every boot. Needs root.
pub fn load(file: &std::path::Path) -> Result<()> {
    launchctl(&["bootstrap", "system", &file.to_string_lossy()]).map(drop)
}

/// Stops the system service `name` and makes launchd forget it. Needs root.
pub fn unload(name: &str) -> Result<()> {
    launchctl(&["bootout", &format!("system/{name}")]).map(drop)
}

/// The services launchd knows in the system and for the signed-in user.
pub fn list_services() -> Result<Vec<ServiceEntry>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut error = None;
    for domain in domains() {
        let text = match launchctl(&["print", &domain]) {
            Ok(text) => text,
            Err(e) => {
                error = Some(e);
                continue;
            }
        };
        let disabled = launchctl(&["print-disabled", &domain])
            .map(|t| parse_disabled(&t))
            .unwrap_or_default();
        for (name, pid) in parse_services(&text) {
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(ServiceEntry {
                display_name: name.clone(),
                state: if pid == 0 {
                    ServiceState::Stopped
                } else {
                    ServiceState::Running
                },
                pid,
                start_type: Some(if disabled.contains(&name) {
                    StartType::Disabled
                } else {
                    StartType::Automatic
                }),
                binary_path: (pid != 0).then(|| crate::ffi::pid_path(pid).ok()).flatten(),
                account: None,
                name,
            });
        }
    }
    match error {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// Whether a service is there to vouch for what it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Not installed.
    Missing,
    /// Installed, but no process of its own runs (stopped, or its state
    /// could not be read).
    NotRunning,
    Running(u32),
}

/// `domain/name` when launchd knows the service there, and its PID.
fn find(name: &str) -> Option<(String, u32)> {
    // Labels go into a path-like target.
    if name.is_empty() || name.contains(['/', ' ']) {
        return None;
    }
    domains().into_iter().find_map(|domain| {
        let target = format!("{domain}/{name}");
        let text = launchctl(&["print", &target]).ok()?;
        Some((target, parse_pid(&text)))
    })
}

fn parse_pid(text: &str) -> u32 {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("pid = ")?.parse().ok())
        .unwrap_or(0)
}

/// Whether the *system* service `name` is there. A user's own service of
/// that name does not count: anyone could make one.
pub fn presence(name: &str) -> Presence {
    match launchctl(&["print", &format!("system/{name}")]) {
        Err(_) => Presence::Missing,
        Ok(text) => match parse_pid(&text) {
            0 => Presence::NotRunning,
            pid => Presence::Running(pid),
        },
    }
}

/// PID of a running system service, None if it is not installed or not
/// running.
pub fn service_pid(name: &str) -> Option<u32> {
    match presence(name) {
        Presence::Running(pid) => Some(pid),
        _ => None,
    }
}

fn target(name: &str) -> Result<(String, u32)> {
    find(name).ok_or_else(|| Error::Os {
        call: "launchctl",
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "no such service"),
    })
}

/// Stops `name` (if it runs), waits up to `timeout` for it to stop, and
/// starts it again.
pub fn restart_service(name: &str, timeout: Duration) -> Result<()> {
    let (target, old) = target(name)?;
    if old != 0 {
        launchctl(&["kill", "SIGTERM", &target])?;
        let deadline = Instant::now() + timeout;
        loop {
            match find(name) {
                // launchd already started it anew.
                Some((_, pid)) if pid != 0 && pid != old => return Ok(()),
                Some((_, 0)) => break,
                _ if Instant::now() > deadline => {
                    return Err(Error::errno("stopping the service", libc::ETIMEDOUT));
                }
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
    launchctl(&["kickstart", &target]).map(drop)
}

pub fn start_service(name: &str) -> Result<()> {
    launchctl(&["kickstart", &target(name)?.0]).map(drop)
}

/// Asks the service to end. launchd starts those again that it is told to
/// keep running.
pub fn stop_service(name: &str) -> Result<()> {
    match target(name)? {
        (_, 0) => Ok(()),
        (target, _) => launchctl(&["kill", "SIGTERM", &target]).map(drop),
    }
}

/// Only whether a service may start can be changed; when it does is in its
/// property list.
pub fn set_start_type(name: &str, start_type: StartType) -> Result<()> {
    let verb = match start_type {
        StartType::Disabled => "disable",
        StartType::Automatic => "enable",
        _ => return Err(crate::unsupported()),
    };
    launchctl(&[verb, &target(name)?.0]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_launchctl() {
        let text = "system = {\n\ttype = system\n\tservices = {\n\t\t     0      - \tcom.a\n\t\t   312      0 \tcom.b.c\n\t}\n\tunmanaged = {\n\t\t 5 0 x\n\t}\n}";
        let list = parse_services(text);
        assert_eq!(list, [("com.a".into(), 0), ("com.b.c".into(), 312)]);
        let off = "disabled services = {\n\t\"com.a\" => disabled\n\t\"com.b\" => enabled\n\t\"com.c\" => true\n}";
        let off = parse_disabled(off);
        assert!(off.contains("com.a") && off.contains("com.c") && off.len() == 2);
        assert_eq!(parse_pid("x = {\n\tstate = running\n\tpid = 77\n}"), 77);
    }

    #[test]
    fn lists_this_macs_services() {
        let list = list_services().unwrap();
        assert!(list.len() > 50, "{}", list.len());
        assert!(list.iter().any(|s| s.pid != 0 && s.binary_path.is_some()));
        assert_eq!(presence("no.such.service"), Presence::Missing);
        assert!(service_pid("com.apple.WindowServer").is_some());
    }
}
