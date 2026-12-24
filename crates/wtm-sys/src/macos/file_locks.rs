//! Which processes have a file or folder open, or work in it. It only
//! looks, and never closes anything.

use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Locker {
    pub pid: u32,
    pub create_time: i64,
    pub name: String,
    pub service: String,
    /// How the process holds the path.
    #[serde(default)]
    pub reason: Hold,
}

/// Why a process keeps a file or folder busy.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Hold {
    /// The process works in the folder or one inside it (a console sitting
    /// there, for example): the folder cannot be removed or renamed.
    WorkingDirectory,
    /// It has the file, or one in the folder, open; also any reason a later
    /// version adds.
    #[default]
    #[serde(other)]
    OpenFile,
}

/// Whether `candidate` is `folder` or lies inside it: compared without case
/// and by whole names, so `C:\Data` does not contain `C:\Database`.
pub fn inside(folder: &str, candidate: &str) -> bool {
    const SEP: char = std::path::MAIN_SEPARATOR;
    let trim = |p: &str| {
        p.replace('/', std::path::MAIN_SEPARATOR_STR)
            .trim_end_matches(SEP)
            .to_lowercase()
    };
    let (folder, candidate) = (trim(folder), trim(candidate));
    !folder.is_empty()
        && (candidate == folder
            || candidate
                .strip_prefix(&folder)
                .is_some_and(|rest| rest.starts_with(SEP)))
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub path: String,
    pub files_checked: usize,
    pub partial: bool,
    pub warnings: Vec<String>,
    pub lockers: Vec<Locker>,
}

const BUDGET: Duration = Duration::from_secs(10);

pub fn scan(path: &Path) -> Result<Report, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let wanted = path.to_string_lossy().into_owned();
    let started = Instant::now();
    let mut report = Report {
        path: wanted.clone(),
        files_checked: 1,
        ..Default::default()
    };
    let mut unreadable = 0;
    let processes = crate::process::ProcessSnapshotter::new()
        .snapshot()
        .map_err(|e| e.to_string())?;
    for p in processes {
        if p.pid == 0 || p.pid == std::process::id() {
            continue;
        }
        if started.elapsed() > BUDGET {
            unreadable += 1;
            continue;
        }
        let Ok(open) = crate::handles::open_paths(p.pid) else {
            unreadable += 1;
            continue;
        };
        let directory =
            crate::control::ProcessHandle::open(p.pid, crate::control::Access::READ_PARAMETERS)
                .and_then(|h| h.current_directory());
        let reason = if directory.is_ok_and(|d| inside(&wanted, &d)) {
            Hold::WorkingDirectory
        } else if open.iter().any(|o| inside(&wanted, o)) {
            Hold::OpenFile
        } else {
            continue;
        };
        report.lockers.push(Locker {
            pid: p.pid,
            create_time: p.create_time,
            name: p.name,
            service: String::new(),
            reason,
        });
    }
    if unreadable > 0 {
        report.partial = true;
        report.warnings.push(format!(
            "{unreadable} processes could not be read; other accounts' need administrator rights."
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_who_has_a_file_open() {
        let dir = std::env::temp_dir().join(format!("wtm-locks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f"), "x").unwrap();
        let mut child = std::process::Command::new("/usr/bin/tail")
            .arg("-f")
            .arg(dir.join("f"))
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let of = |p: &Path| scan(p).unwrap().lockers;
        let (file, folder) = (of(&dir.join("f")), of(&dir));
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        for found in [file, folder] {
            let hold = found.iter().find(|l| l.pid == child.id()).unwrap();
            assert_eq!(hold.reason, Hold::OpenFile);
        }
    }

    #[test]
    fn compares_whole_names() {
        assert!(inside("/a/Data", "/a/data/x"));
        assert!(!inside("/a/Data", "/a/Database"));
    }
}
