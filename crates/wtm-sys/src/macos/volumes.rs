//! Mounted volumes with their label, file system and free space.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Volume {
    /// Where it is mounted, e.g. `/` or `/Volumes/Backup`.
    pub root: String,
    pub label: String,
    pub file_system: String,
    pub kind: DriveKind,
    pub total: u64,
    /// Free space available to the calling user (quotas applied).
    pub free: u64,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// Share of the volume in use, 0..=100.
    pub fn used_percent(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.used() as f64 / self.total as f64 * 100.0) as f32
        }
    }
}

/// `MNT_REMOVABLE`, not in libc.
const REMOVABLE: u32 = 0x200;

/// The mounted file systems, as last known: asks no disk or server.
fn mounts() -> Vec<libc::statfs> {
    // SAFETY: without a buffer it returns the number of file systems.
    let n = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    // Some may be mounted meanwhile.
    let room = usize::try_from(n).unwrap_or(0) + 8;
    let mut out: Vec<libc::statfs> = Vec::with_capacity(room);
    let bytes = (room * size_of::<libc::statfs>()) as i32;
    // SAFETY: room for `bytes` bytes; it returns how many entries it wrote.
    unsafe {
        let n = libc::getfsstat(out.as_mut_ptr(), bytes, libc::MNT_NOWAIT);
        out.set_len(usize::try_from(n).unwrap_or(0).min(room));
    }
    out
}

fn root_of(m: &libc::statfs) -> String {
    crate::ffi::chars(&m.f_mntonname)
}

fn kind(m: &libc::statfs) -> DriveKind {
    if m.f_flags & libc::MNT_LOCAL as u32 == 0 {
        DriveKind::Network
    } else if matches!(
        crate::ffi::chars(&m.f_fstypename).as_str(),
        "cd9660" | "udf" | "cddafs"
    ) {
        DriveKind::Optical
    } else if m.f_flags & REMOVABLE != 0 {
        DriveKind::Removable
    } else {
        DriveKind::Fixed
    }
}

/// The name Finder shows. The startup volume's is that of the link to it in
/// `/Volumes`.
fn label(root: &str) -> String {
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if root != "/" {
        return name(Path::new(root));
    }
    std::fs::read_dir("/Volumes")
        .into_iter()
        .flatten()
        .flatten()
        .find(|e| std::fs::read_link(e.path()).is_ok_and(|t| t == Path::new("/")))
        .map(|e| name(&e.path()))
        .unwrap_or_default()
}

fn volume(m: &libc::statfs) -> Volume {
    let root = root_of(m);
    let block = u64::from(m.f_bsize);
    Volume {
        label: label(&root),
        root,
        file_system: crate::ffi::chars(&m.f_fstypename),
        kind: kind(m),
        total: m.f_blocks * block,
        free: m.f_bavail * block,
    }
}

/// The volumes Finder shows. macOS's own helper volumes (which share the
/// startup volume's space) are left out.
pub fn volumes() -> Vec<Volume> {
    mounts()
        .iter()
        .filter(|m| m.f_flags & libc::MNT_DONTBROWSE as u32 == 0 || root_of(m) == "/")
        .map(volume)
        .filter(|v| v.total > 0)
        .collect()
}

/// The volumes mounted at these paths only.
pub fn volumes_at(roots: &[String]) -> Vec<Volume> {
    mounts()
        .iter()
        .filter(|m| roots.contains(&root_of(m)))
        .map(volume)
        .collect()
}

/// Whether `path` is on a local fixed drive, so reading it answers at once.
/// This reads the list of mounted volumes only.
pub fn on_fixed_drive(path: &str) -> bool {
    path.starts_with('/')
        && mounts()
            .iter()
            .filter(|m| Path::new(path).starts_with(root_of(m)))
            .max_by_key(|m| root_of(m).len())
            .is_some_and(|m| {
                kind(m) == DriveKind::Fixed
                    && !crate::ffi::chars(&m.f_fstypename).starts_with("autofs")
            })
}

/// Whether `path` is on a local fixed drive and still is once every link in
/// it is followed.
///
/// The links are read, not followed, so asking contacts nobody. A link made
/// between this and the opening is not seen.
pub fn stays_on_fixed_drives(path: &str) -> bool {
    on_fixed_drive(path)
        && links_stay_local(
            path,
            |p| match std::fs::symlink_metadata(p) {
                Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(p)
                    .map(|target| Some(target.to_string_lossy().into_owned()))
                    .map_err(drop),
                Ok(_) => Ok(None),
                Err(_) => Err(()),
            },
            on_fixed_drive,
        )
}

/// Longer chains than any real one, and those that go in a circle.
const MAX_LINKS: usize = 32;

/// `link` gives a path's target when its last part is a link.
fn links_stay_local(
    path: &str,
    link: impl Fn(&Path) -> Result<Option<String>, ()>,
    fixed: impl Fn(&str) -> bool,
) -> bool {
    use std::path::{Component, PathBuf};
    let mut todo = PathBuf::from(path);
    'links: for _ in 0..MAX_LINKS {
        let mut done = PathBuf::new();
        let parts: Vec<_> = todo.components().collect();
        for (i, part) in parts.iter().enumerate() {
            match part {
                Component::Prefix(_) | Component::RootDir => {
                    done.push(part);
                    continue;
                }
                Component::CurDir => continue,
                Component::ParentDir => {
                    done.pop();
                    continue;
                }
                Component::Normal(name) => done.push(name),
            }
            let target = match link(&done) {
                Err(()) => return false,
                Ok(None) => continue,
                Ok(Some(target)) => target,
            };
            let mut next = if target.starts_with('/') {
                if !fixed(&target) {
                    return false;
                }
                PathBuf::from(target)
            } else {
                done.parent().unwrap_or(Path::new("/")).join(target)
            };
            next.extend(&parts[i + 1..]);
            todo = next;
            continue 'links;
        }
        // Relative links can lead to another volume too.
        return todo.to_str().is_some_and(fixed);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_links_without_leaving() {
        let link = |p: &Path| match p.to_str().unwrap() {
            "/a/net" => Ok(Some("/Network/x".to_owned())),
            "/a/up" => Ok(Some("../b".to_owned())),
            "/a/loop" => Ok(Some("loop".to_owned())),
            "/gone" => Err(()),
            _ => Ok(None),
        };
        let ok = |p| links_stay_local(p, link, |p| !p.starts_with("/Network"));
        assert!(ok("/a/file"));
        assert!(ok("/a/up/file"));
        assert!(!ok("/a/net/file"));
        assert!(!ok("/a/loop"));
        assert!(!ok("/gone"));
    }

    #[test]
    fn lists_the_startup_volume() {
        let list = volumes();
        let root = list.iter().find(|v| v.root == "/").unwrap();
        assert!(root.total > root.free && root.free > 0);
        assert_eq!(root.kind, DriveKind::Fixed);
        assert_eq!(volumes_at(&["/".to_owned()]).len(), 1);
        assert!(stays_on_fixed_drives("/bin/ls"));
        assert!(!on_fixed_drive("bin/ls"));
    }
}
