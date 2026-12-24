//! Why a process does not go away.

use crate::Result;
use crate::process::ProcessSnapshotter;

/// A process holding on to the one asked about.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub handles: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EndReport {
    /// Windows has begun ending it.
    pub deleting: bool,
    /// It has an exit code: it has ended and only its object remains.
    pub exited: bool,
    pub threads: u32,
    /// Windows protects it, and how ("light protection, Antimalware").
    pub protection: Option<String>,
    /// Ending it would stop Windows with a blue screen.
    pub critical: bool,
    /// Whether a handle opened to end it came with that right; `None` when
    /// it could not be opened at all (`open_error`).
    pub can_end: Option<bool>,
    pub open_error: Option<String>,
    /// Other processes with handles to it; while they hold them, Windows
    /// cannot remove it. Empty without administrator rights on recent
    /// Windows, which hides object addresses.
    pub holders: Vec<Holder>,
    /// Whether the handle table showed object addresses at all.
    pub holders_known: bool,
    /// Loaded drivers known to withhold the right to end processes.
    pub guards: Vec<(String, String)>,
}

/// Everything that explains why `pid`, started at `create_time` (0: not
/// checked), is still there. A process that has ended stays in the list
/// until its parent asks how, so then the parent is the holder.
pub fn why_alive(pid: u32, create_time: i64) -> Result<EndReport> {
    let entry = crate::process::lookup(pid)?;
    if create_time != 0 && entry.create_time != create_time {
        return Err(crate::Error::Reused { pid });
    }
    // SAFETY: signal 0 is only checked, never sent.
    let r = unsafe { libc::kill(pid as i32, 0) };
    let refused = (r != 0).then(std::io::Error::last_os_error);
    let holders = entry
        .zombie
        .then(|| crate::process::lookup(entry.parent).ok())
        .flatten()
        .map(|parent| Holder {
            pid: parent.pid,
            name: parent.short_name,
            handles: 1,
        });
    Ok(EndReport {
        deleting: entry.zombie,
        exited: entry.zombie,
        threads: ProcessSnapshotter::new()
            .threads(pid)
            .map_or(0, |t| t.len() as u32),
        protection: None,
        critical: pid <= 1,
        can_end: Some(refused.is_none()),
        open_error: refused.map(|e| e.to_string()),
        holders: holders.into_iter().collect(),
        holders_known: true,
        guards: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_uncollected_child_is_held_by_its_parent() {
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let report = why_alive(child.id(), 0).unwrap();
        child.wait().unwrap();
        assert!(report.exited);
        assert_eq!(report.holders[0].pid, std::process::id());
        assert!(why_alive(1, 0).unwrap().critical);
    }
}
