//! The file descriptors a process holds, in the place of Windows' handles:
//! type, name and open flags. Other accounts' processes need root.

use crate::Result;
use crate::control::ProcessHandle;
use crate::ffi;

/// Handles listed at most. The list's size comes from the target, which
/// may leak millions; past this the read is refused rather than allocated.
pub const MOST_HANDLES: usize = 200_000;

/// One handle the process holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HandleInfo {
    pub value: u64,
    /// The object type, such as "File", "Key" or "Event"; empty when
    /// Windows did not name the type.
    pub kind: String,
    /// The object's name: a path for files (`C:\…`) and keys (`HKLM\…`),
    /// "name (PID)" for processes; `None` for unnamed objects and those
    /// not read.
    pub name: Option<String>,
    /// The access rights granted to the handle.
    pub access: u32,
}

/// The handles of a process and how many of their names could be read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HandleReport {
    /// How many handles the process holds.
    pub total: usize,
    /// Empty when `total` exceeds [`MOST_HANDLES`].
    pub handles: Vec<HandleInfo>,
    /// Whether names could be read at all (`PROCESS_DUP_HANDLE`).
    pub can_name: bool,
    /// Some names were not read: the cap or the time budget was reached,
    /// or a file did not answer in time.
    pub names_incomplete: bool,
}

impl HandleReport {
    pub fn too_many(&self) -> bool {
        self.total > MOST_HANDLES
    }
}

/// `struct proc_fileinfo`, `struct vnode_info` and a path.
const VNODE_PATH_AT: usize = 24 + 152;
const VNODE_SIZE: usize = VNODE_PATH_AT + 1024;
const PROC_PIDLISTFDS: i32 = 1;
const PROC_PIDFDVNODEPATHINFO: i32 = 2;
const VNODE: u32 = 1;

/// (descriptor, type) pairs.
fn descriptors(pid: u32) -> Result<Vec<(i32, u32)>> {
    let list: Vec<libc::proc_fdinfo> = ffi::pid_list(pid, PROC_PIDLISTFDS, 256, MOST_HANDLES)?;
    Ok(list.iter().map(|f| (f.proc_fd, f.proc_fdtype)).collect())
}

/// The path and open flags of a file descriptor.
fn file(pid: u32, fd: i32) -> Option<(String, u32)> {
    let d = ffi::fd_info_bytes(pid, fd, PROC_PIDFDVNODEPATHINFO, VNODE_SIZE)?;
    Some((ffi::text(&d[VNODE_PATH_AT..]), ffi::u32_at(&d, 0)?))
}

/// The paths of the files and folders `pid` has open.
pub(crate) fn open_paths(pid: u32) -> Result<Vec<String>> {
    Ok(descriptors(pid)?
        .into_iter()
        .filter(|(_, kind)| *kind == VNODE)
        .filter_map(|(fd, _)| Some(file(pid, fd)?.0))
        .filter(|p| !p.is_empty())
        .collect())
}

fn kind_name(kind: u32) -> &'static str {
    match kind {
        VNODE => "File",
        2 => "Socket",
        3 => "Shared memory",
        4 => "Semaphore",
        5 => "Kqueue",
        6 => "Pipe",
        7 => "File events",
        9 => "Network policy",
        10 => "Channel",
        11 => "Nexus",
        _ => "",
    }
}

impl ProcessHandle {
    /// The process's file descriptors, with the paths of files.
    pub fn handles(&self, can_name: bool) -> Result<HandleReport> {
        let list = descriptors(self.pid())?;
        let handles = list
            .iter()
            .map(|&(fd, kind)| {
                let file = (can_name && kind == VNODE)
                    .then(|| file(self.pid(), fd))
                    .flatten();
                HandleInfo {
                    value: fd as u64,
                    kind: kind_name(kind).to_owned(),
                    access: file.as_ref().map_or(0, |f| f.1),
                    name: file.map(|f| f.0).filter(|n| !n.is_empty()),
                }
            })
            .collect();
        Ok(HandleReport {
            total: list.len(),
            handles,
            can_name,
            names_incomplete: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Access;

    #[test]
    fn lists_an_open_file() {
        let path = std::env::temp_dir().join(format!("wtm-fd-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        let own = ProcessHandle::open(std::process::id(), Access::QUERY).unwrap();
        let report = own.handles(true).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            report
                .handles
                .iter()
                .any(|h| h.kind == "File" && h.name.as_deref().is_some_and(|n| n.ends_with(name)))
        );
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}
