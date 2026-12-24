//! Startup programs: the launch agents and daemons that apps installed,
//! allowed or not the way `launchctl enable` and `disable` do. macOS's own,
//! and those that apps register from inside their bundle, are not listed.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wtm_sys::plist::Plist;
use wtm_sys::services;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartupScope {
    CurrentUser,
    /// Changing these requires elevation.
    AllUsers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartupSource {
    /// A launch agent: runs in the user's session.
    Run,
    /// A launch daemon: runs as root from boot on.
    Run32,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupEntry {
    pub name: String,
    /// The program, quoted, and its arguments.
    pub command: String,
    pub scope: StartupScope,
    pub source: StartupSource,
    pub enabled: bool,
}

/// A launchd job's property list.
pub(crate) struct Job {
    pub label: String,
    pub command: String,
    pub file: PathBuf,
    pub scope: StartupScope,
    pub daemon: bool,
    pub enabled: bool,
    /// Starts by itself when loaded.
    pub at_load: bool,
    /// Starts at times or intervals.
    pub scheduled: bool,
}

fn folders() -> Vec<(PathBuf, StartupScope, bool)> {
    let mut out = vec![
        (
            "/Library/LaunchAgents".into(),
            StartupScope::AllUsers,
            false,
        ),
        (
            "/Library/LaunchDaemons".into(),
            StartupScope::AllUsers,
            true,
        ),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let own = Path::new(&home).join("Library/LaunchAgents");
        out.insert(0, (own, StartupScope::CurrentUser, false));
    }
    out
}

fn command(job: &Plist) -> Option<String> {
    let mut words: Vec<String> = job
        .get("ProgramArguments")
        .map(|a| a.items().iter().filter_map(Plist::text).collect())
        .unwrap_or_default();
    if let Some(program) = job.get("Program").and_then(|p| p.text()) {
        // `Program` is what runs; the first argument is only its name.
        match words.first_mut() {
            Some(first) => *first = program,
            None => words.push(program),
        }
    }
    let (program, arguments) = words.split_first()?;
    let mut out = format!("\"{program}\"");
    for a in arguments {
        out.push(' ');
        if a.is_empty() || a.contains(char::is_whitespace) {
            out.push_str(&format!("\"{a}\""));
        } else {
            out.push_str(a);
        }
    }
    Some(out)
}

fn read_job(
    file: &Path,
    scope: StartupScope,
    daemon: bool,
    disabled: &HashSet<String>,
) -> Option<Job> {
    let list = Plist::read(file)?;
    let flag = |key: &str| list.get(key).and_then(|v| v.bool());
    let label = list.get("Label")?.text()?;
    Some(Job {
        command: command(&list)?,
        file: file.to_owned(),
        scope,
        daemon,
        enabled: !disabled.contains(&label) && flag("Disabled") != Some(true),
        // `KeepAlive` can also be a dictionary of conditions.
        at_load: flag("RunAtLoad") == Some(true) || list.get("KeepAlive").is_some(),
        scheduled: list.get("StartInterval").is_some()
            || list.get("StartCalendarInterval").is_some(),
        label,
    })
}

pub(crate) fn jobs() -> Vec<Job> {
    let (system, user) = (services::disabled(true), services::disabled(false));
    let mut out = Vec::new();
    for (folder, scope, daemon) in folders() {
        let disabled = if daemon { &system } else { &user };
        let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
        out.extend(
            files
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "plist"))
                .filter_map(|p| read_job(&p, scope, daemon, disabled)),
        );
    }
    out
}

pub fn list_startup() -> Vec<StartupEntry> {
    let mut out: Vec<StartupEntry> = jobs()
        .into_iter()
        .filter(|j| j.at_load)
        .map(|j| StartupEntry {
            name: j.label,
            command: j.command,
            scope: j.scope,
            source: if j.daemon {
                StartupSource::Run32
            } else {
                StartupSource::Run
            },
            enabled: j.enabled,
        })
        .collect();
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

/// The program a startup command runs: the quoted path.
pub fn executable(command: &str, _var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (path, _) = command.trim().strip_prefix('"')?.split_once('"')?;
    (path.starts_with('/') && path.len() <= 1024).then(|| path.to_owned())
}

/// Enables or disables a startup entry without deleting it, from the next
/// login on. Daemons need root.
pub fn set_startup_enabled(entry: &StartupEntry, enabled: bool) -> io::Result<()> {
    let daemon = entry.source == StartupSource::Run32;
    services::set_enabled(&entry.name, daemon, enabled).map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_job() {
        let file = std::env::temp_dir().join(format!("wtm-job-{}.plist", std::process::id()));
        std::fs::write(
            &file,
            "<plist><dict><key>Label</key><string>a.b</string>\
             <key>ProgramArguments</key><array><string>/A B/x</string><string>-f</string>\
             <string>c d</string></array><key>RunAtLoad</key><true/>\
             <key>StartInterval</key><integer>60</integer></dict></plist>",
        )
        .unwrap();
        let read =
            |off: &HashSet<String>| read_job(&file, StartupScope::CurrentUser, false, off).unwrap();
        let job = read(&HashSet::new());
        assert_eq!(job.command, "\"/A B/x\" -f \"c d\"");
        assert_eq!(executable(&job.command, |_| None).unwrap(), "/A B/x");
        assert!(job.enabled && job.at_load && job.scheduled);
        assert!(!read(&HashSet::from(["a.b".to_owned()])).enabled);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn lists_without_failing() {
        for e in list_startup() {
            assert!(!e.name.is_empty() && !e.command.is_empty());
        }
    }
}
