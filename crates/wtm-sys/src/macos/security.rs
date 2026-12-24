//! Who may change files: owner, mode and access control list.
//!
//! Callers describe permissions with Windows security descriptors. Only one
//! thing in them matters here: whether ordinary users may read. Nobody but
//! the owner ever may write.

use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use crate::{Error, Result};

fn failed(call: &'static str) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Os { call, source }
}

/// The mode for a file or folder with the descriptor `sddl`.
fn mode(sddl: &str, folder: bool) -> u32 {
    let everyone = [";;;BU)", ";;;IU)", ";;;WD)", ";;;AU)"];
    match (everyone.iter().any(|e| sddl.contains(e)), folder) {
        (true, true) => 0o755,
        (true, false) => 0o644,
        (false, true) => 0o700,
        (false, false) => 0o600,
    }
}

/// Gives `path` the permissions `sddl` describes.
pub fn set_dacl(path: &Path, sddl: &str) -> Result<()> {
    let folder = path.metadata().map_err(failed("stat"))?.is_dir();
    let permissions = std::fs::Permissions::from_mode(mode(sddl, folder));
    std::fs::set_permissions(path, permissions).map_err(failed("chmod"))
}

/// Creates the file `path` (replacing one already there) with the
/// permissions `sddl` describes from the start.
pub fn create_private(path: &Path, sddl: &str) -> Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed("unlink")(e)),
        _ => {}
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode(sddl, false))
        .open(path)
        .map_err(failed("open"))
}

/// What [`secure_dir`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Secured {
    /// There was nothing; it was created.
    Created,
    /// A directory only root controls: its mode was set again.
    Kept,
    /// Not to be trusted (a link, or someone else's): moved to this path,
    /// and created anew.
    Replaced(PathBuf),
    /// Something untrusted kept coming back at the path while it was being
    /// replaced: nothing in it may be relied on.
    Contested,
}

/// Makes `path` a directory that nobody but root (or, when this process
/// does not run as root, its own account) controls. It is kept only when it
/// and everything in it belong to them, are no links or extra hard links,
/// and let nobody else write. Anything else is moved aside whole (a link
/// itself, never its target) and a new one created.
pub fn secure_dir(path: &Path, sddl: &str) -> Result<Secured> {
    let mode = mode(sddl, true);
    let create = || {
        std::fs::DirBuilder::new().mode(mode).create(path)?;
        // The mode given at creation is cut by the umask.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    };
    let exists = |e: &std::io::Error| e.kind() == std::io::ErrorKind::AlreadyExists;
    let mut aside = None;
    for _ in 0..4 {
        match create() {
            Ok(()) => return Ok(aside.map_or(Secured::Created, Secured::Replaced)),
            Err(e) if exists(&e) => {}
            Err(e) => return Err(failed("mkdir")(e)),
        }
        if aside.is_none() && tree_fault(path, MOST_ENTRIES).is_none() {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .map_err(failed("chmod"))?;
            return Ok(Secured::Kept);
        }
        let to = free_name(path);
        std::fs::rename(path, &to).map_err(failed("rename"))?;
        aside.get_or_insert(to);
    }
    Ok(Secured::Contested)
}

/// [`secure_dir`] for a folder of programs.
pub fn secure_program_dir(path: &Path, sddl: &str) -> Result<Secured> {
    secure_dir(path, sddl)
}

/// A folder with more is not judged, and so not trusted.
const MOST_ENTRIES: usize = 100_000;

fn free_name(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".untrusted-{}", std::process::id()));
    let base = PathBuf::from(name);
    let mut to = base.clone();
    let mut n = 1;
    while to.symlink_metadata().is_ok() {
        to = PathBuf::from(format!("{}-{n}", base.display()));
        n += 1;
    }
    to
}

/// What is wrong with `path` itself: links are not followed, but refused.
fn fault(path: &Path, trusted: &[u32]) -> Option<String> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) => return Some(e.to_string()),
    };
    let uid = meta.uid();
    if meta.is_symlink() {
        Some("is a link".to_owned())
    } else if !trusted.contains(&uid) {
        let name = crate::token::user_name(uid).unwrap_or_default();
        Some(format!("owned by {name} ({uid})"))
    } else if meta.mode() & 0o002 != 0 {
        Some("everyone may write".to_owned())
    } else if meta.mode() & 0o020 != 0 && meta.gid() != 0 {
        Some(format!("group {} may write", meta.gid()))
    } else if meta.is_file() && meta.nlink() > 1 {
        Some("has another name (hard link)".to_owned())
    } else if grants_more(path) {
        Some("an access control list grants more rights".to_owned())
    } else {
        None
    }
}

/// The accounts whose files a folder may hold: root's, and our own when we
/// are not root.
fn tree_fault(path: &Path, most: usize) -> Option<String> {
    // SAFETY: always succeeds.
    let trusted = [0, unsafe { libc::geteuid() }];
    let mut left = most;
    let mut todo = vec![path.to_owned()];
    while let Some(p) = todo.pop() {
        left = match left.checked_sub(1) {
            Some(left) => left,
            None => return Some("too many files".to_owned()),
        };
        if let Some(f) = fault(&p, &trusted) {
            return Some(format!("{}: {f}", p.display()));
        }
        if p.is_dir() {
            match std::fs::read_dir(&p) {
                Ok(entries) => todo.extend(entries.flatten().map(|e| e.path())),
                Err(e) => return Some(format!("{}: {e}", p.display())),
            }
        } else if p == path {
            return Some(format!("{}: not a folder", p.display()));
        }
    }
    None
}

unsafe extern "C" {
    fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Whether an access control list allows somebody something the mode does
/// not show. Lists that only deny, as macOS puts on many folders, do not.
fn grants_more(path: &Path) -> bool {
    const EXTENDED: c_int = 0x100;
    const FIRST: c_int = 0;
    const NEXT: c_int = -1;
    const DENY: c_int = 2;
    let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: a live path; entries are used only while the list lives, which
    // is freed once.
    unsafe {
        let acl = acl_get_link_np(name.as_ptr(), EXTENDED);
        if acl.is_null() {
            // No list; anything else is not judged, and so not trusted.
            let why = std::io::Error::last_os_error();
            return why.raw_os_error() != Some(libc::ENOENT);
        }
        let mut entry = std::ptr::null_mut();
        let mut which = FIRST;
        let mut more = false;
        while acl_get_entry(acl, which, &mut entry) == 0 {
            let mut tag = 0;
            more |= acl_get_tag_type(entry, &mut tag) != 0 || tag != DENY;
            which = NEXT;
        }
        acl_free(acl);
        more
    }
}

/// `path` and the folders it is in, innermost first; `None` unless it is
/// absolute and plain.
fn chain(path: &Path) -> Option<Vec<&Path>> {
    let plain = path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    plain.then(|| path.ancestors().collect())
}

fn first_fault(path: &Path, with_itself: bool) -> Option<String> {
    let Some(chain) = chain(path) else {
        return Some(format!("{}: not a plain absolute path", path.display()));
    };
    chain
        .into_iter()
        .skip(usize::from(!with_itself))
        .find_map(|p| Some(format!("{}: {}", p.display(), fault(p, &[0])?)))
}

/// Whether only root can change the program at `path` or put another in its
/// place. A service running as root from anywhere else hands root to
/// whoever can. The admin group does not count as root: programs its
/// members start could then become root without a password.
pub fn only_admins_control(path: &Path) -> Result<bool> {
    path.symlink_metadata().map_err(failed("stat"))?;
    Ok(first_fault(path, true).is_none())
}

/// Whether nobody but root can move, remove or replace any folder `path`
/// lies in. The path must be absolute and plain (no `.` or `..`), and no
/// folder on the way may be a link.
pub fn only_admins_move(path: &Path) -> Result<bool> {
    Ok(first_fault(path, false).is_none())
}

/// Why [`only_admins_control`] refuses `path`, for a person to act on: the
/// first file or folder at fault and what is wrong with it. It only
/// explains and decides nothing.
pub fn control_refusal(path: &Path) -> String {
    first_fault(path, true).unwrap_or_else(|| format!("{}: no cause found", path.display()))
}

/// Threads act as other accounts only on Windows.
pub fn thread_user_sid() -> Result<String> {
    Err(crate::unsupported())
}

/// The ID of the account this process runs as.
pub fn current_user_sid() -> Result<String> {
    // SAFETY: always succeeds.
    Ok(unsafe { libc::geteuid() }.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FRFX;;;BU)";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtm-sec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn only_root_controls_system_programs() {
        assert!(only_admins_control(Path::new("/bin/ls")).unwrap());
        assert!(only_admins_move(Path::new("/usr/bin/x")).unwrap());
        // SAFETY: always succeeds.
        if unsafe { libc::geteuid() } != 0 {
            let own = std::env::current_exe().unwrap();
            assert!(!only_admins_control(&own).unwrap());
            assert!(!control_refusal(&own).is_empty());
        }
        assert!(!only_admins_move(Path::new("/usr/../bin/ls")).unwrap());
        // A link to /private/tmp.
        assert!(!only_admins_move(Path::new("/tmp/x")).unwrap());
    }

    #[test]
    fn untrusted_folders_are_moved_aside() {
        let base = scratch("dir");
        let dir = base.join("data");
        assert_eq!(secure_dir(&dir, PUBLIC).unwrap(), Secured::Created);
        std::fs::write(dir.join("f"), "x").unwrap();
        assert_eq!(secure_dir(&dir, PUBLIC).unwrap(), Secured::Kept);
        let everyone = std::fs::Permissions::from_mode(0o666);
        std::fs::set_permissions(dir.join("f"), everyone).unwrap();
        let Secured::Replaced(aside) = secure_dir(&dir, PUBLIC).unwrap() else {
            panic!("kept a file everyone may write");
        };
        assert!(aside.join("f").exists() && !dir.join("f").exists());
        std::fs::remove_dir(&dir).unwrap();
        std::os::unix::fs::symlink("/bin", &dir).unwrap();
        assert!(matches!(
            secure_dir(&dir, PUBLIC).unwrap(),
            Secured::Replaced(_)
        ));
        assert!(Path::new("/bin/ls").exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn private_files_are_private() {
        let base = scratch("file");
        let path = base.join("secret");
        std::fs::write(&path, "old").unwrap();
        drop(create_private(&path, "D:P(A;;FA;;;SY)").unwrap());
        let meta = path.metadata().unwrap();
        assert_eq!((meta.mode() & 0o777, meta.len()), (0o600, 0));
        std::fs::remove_dir_all(base).unwrap();
    }
}
