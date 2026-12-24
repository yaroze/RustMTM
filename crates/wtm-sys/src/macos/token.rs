//! A process's account and groups, in the place of a Windows access token.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Mutex, PoisonError};

use crate::Result;
use crate::control::ProcessHandle;

/// An account or group ID and, when it has one, its name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    /// The numeric ID.
    pub sid: String,
    pub name: Option<String>,
}

/// A group in the token and how the token uses it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenGroup {
    pub account: Account,
    /// `SE_GROUP_*` flags.
    pub attributes: u32,
}

impl TokenGroup {
    const MANDATORY: u32 = 0x1;
    const ENABLED: u32 = 0x4;
    const OWNER: u32 = 0x8;
    const DENY_ONLY: u32 = 0x10;
    const INTEGRITY: u32 = 0x20;
    const RESOURCE: u32 = 0x2000_0000;
    const LOGON_ID: u32 = 0xC000_0000;
    /// Grants access; a group that is only used to deny access, or is
    /// switched off, does not.
    pub fn enabled(&self) -> bool {
        self.attributes & Self::ENABLED != 0
    }

    /// Only checked against deny entries: how UAC filters Administrators
    /// out of a standard token.
    pub fn deny_only(&self) -> bool {
        self.attributes & Self::DENY_ONLY != 0
    }

    /// Cannot be switched off.
    pub fn mandatory(&self) -> bool {
        self.attributes & Self::MANDATORY != 0
    }

    /// May be set as the owner of new objects.
    pub fn owner(&self) -> bool {
        self.attributes & Self::OWNER != 0
    }

    /// The token's integrity level.
    pub fn integrity(&self) -> bool {
        self.attributes & Self::INTEGRITY != 0
    }

    /// Identifies the sign-in session.
    pub fn logon_id(&self) -> bool {
        self.attributes & Self::LOGON_ID == Self::LOGON_ID
    }

    /// A domain-local group.
    pub fn resource(&self) -> bool {
        self.attributes & Self::RESOURCE != 0
    }
}

/// A privilege in the token and whether it is switched on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenPrivilege {
    /// Such as "SeShutdownPrivilege".
    pub name: String,
    /// What it allows, in the language of Windows, such as "Shut down the
    /// system".
    pub description: Option<String>,
    /// `SE_PRIVILEGE_*` flags.
    pub attributes: u32,
}

impl TokenPrivilege {
    const ENABLED_BY_DEFAULT: u32 = 0x1;
    const ENABLED: u32 = 0x2;
    /// In effect now. A disabled privilege is held but must be switched on
    /// before it counts.
    pub fn enabled(&self) -> bool {
        self.attributes & Self::ENABLED != 0
    }

    pub fn enabled_by_default(&self) -> bool {
        self.attributes & Self::ENABLED_BY_DEFAULT != 0
    }
}

/// What a process's token holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenReport {
    pub user: Account,
    /// The Remote Desktop session the token belongs to.
    pub session: u32,
    /// Runs in an app container (a sandbox for packaged apps and browser
    /// renderers).
    pub app_container: bool,
    /// In the token's order.
    pub groups: Vec<TokenGroup>,
    pub privileges: Vec<TokenPrivilege>,
}

impl ProcessHandle {
    /// The process's token: account, groups and privileges. Needs
    /// [`crate::control::Access::QUERY`].
    pub fn token_report(&self) -> Result<TokenReport> {
        let uid = crate::process::lookup(self.pid())?.uid;
        let groups = groups_of(uid)
            .into_iter()
            .map(|gid| TokenGroup {
                account: Account {
                    sid: gid.to_string(),
                    name: group_name(gid),
                },
                attributes: TokenGroup::ENABLED | TokenGroup::MANDATORY,
            })
            .collect();
        Ok(TokenReport {
            user: Account {
                sid: uid.to_string(),
                name: user_name(uid),
            },
            session: uid,
            app_container: false,
            groups,
            privileges: Vec::new(),
        })
    }
}

/// Room for an account's strings; real ones take a few hundred bytes.
const ROOM: usize = 16 * 1024;

/// Accounts and groups change rarely, and a lookup asks another process.
type Names = Mutex<Option<HashMap<u32, Option<String>>>>;

fn cached(names: &Names, id: u32, look_up: impl FnOnce() -> Option<String>) -> Option<String> {
    let known = |n: &Names| {
        n.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_default()
            .get(&id)
            .cloned()
    };
    if let Some(name) = known(names) {
        return name;
    }
    let name = look_up();
    names
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(id, name.clone());
    name
}

/// What `f` reads from the account `find` finds.
fn account<T>(
    find: impl FnOnce(*mut libc::passwd, &mut [libc::c_char], *mut *mut libc::passwd) -> i32,
    f: impl FnOnce(&libc::passwd) -> T,
) -> Option<T> {
    // SAFETY: a structure of integers and pointers, for which zero is valid.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut room = vec![0; ROOM];
    let mut found = std::ptr::null_mut();
    if find(&mut entry, &mut room, &mut found) != 0 {
        return None;
    }
    // SAFETY: null, or `entry`, whose strings are in `room`; both live.
    unsafe { found.as_ref() }.map(f)
}

fn account_of<T>(uid: u32, f: impl FnOnce(&libc::passwd) -> T) -> Option<T> {
    account(
        // SAFETY: valid pointers and the room's length.
        |entry, room, found| unsafe {
            libc::getpwuid_r(uid, entry, room.as_mut_ptr(), room.len(), found)
        },
        f,
    )
}

pub(crate) fn user_name(uid: u32) -> Option<String> {
    static NAMES: Names = Mutex::new(None);
    cached(&NAMES, uid, || {
        // SAFETY: a NUL-terminated string of the entry.
        account_of(uid, |p| unsafe { CStr::from_ptr(p.pw_name) }.to_owned())?
            .into_string()
            .ok()
    })
}

pub(crate) fn user_id(name: &str) -> Option<u32> {
    let name = CString::new(name).ok()?;
    account(
        // SAFETY: valid pointers, the name and the room's length.
        |entry, room, found| unsafe {
            libc::getpwnam_r(name.as_ptr(), entry, room.as_mut_ptr(), room.len(), found)
        },
        |p| p.pw_uid,
    )
}

/// The home folder of an account.
pub fn home_of(uid: u32) -> Option<std::path::PathBuf> {
    account_of(uid, |p| {
        // SAFETY: a NUL-terminated string of the entry.
        let dir = unsafe { CStr::from_ptr(p.pw_dir) };
        std::path::PathBuf::from(dir.to_string_lossy().into_owned())
    })
}

fn group_name(gid: u32) -> Option<String> {
    static NAMES: Names = Mutex::new(None);
    cached(&NAMES, gid, || {
        // SAFETY: as in `account`.
        let mut entry: libc::group = unsafe { std::mem::zeroed() };
        let mut room = vec![0; ROOM * 4];
        let mut found = std::ptr::null_mut();
        // SAFETY: valid pointers and the room's length.
        let r =
            unsafe { libc::getgrgid_r(gid, &mut entry, room.as_mut_ptr(), room.len(), &mut found) };
        if r != 0 {
            return None;
        }
        // SAFETY: null, or `entry`, whose strings are in `room`.
        unsafe {
            let entry = found.as_ref()?;
            CStr::from_ptr(entry.gr_name).to_str().ok().map(Into::into)
        }
    })
}

/// The groups an account is in, its own first.
/// Whether this process's account may administer the Mac: root, or a member
/// of the admin group.
pub fn may_administer() -> bool {
    // SAFETY: always succeeds.
    account_may_administer(unsafe { libc::getuid() })
}

pub(crate) fn account_may_administer(uid: u32) -> bool {
    /// The admin group.
    const ADMIN: u32 = 80;
    uid == 0 || groups_of(uid).contains(&ADMIN)
}

pub(crate) fn groups_of(uid: u32) -> Vec<u32> {
    let Some((name, gid)) = account_of(uid, |p| {
        // SAFETY: a NUL-terminated string of the entry.
        let name = unsafe { CStr::from_ptr(p.pw_name) };
        (name.to_owned(), p.pw_gid)
    }) else {
        return Vec::new();
    };
    let mut groups = vec![0i32; 256];
    let mut n = groups.len() as i32;
    // SAFETY: a live string and room for `n` groups. With too little room it
    // fills what there is.
    unsafe { libc::getgrouplist(name.as_ptr(), gid as i32, groups.as_mut_ptr(), &mut n) };
    groups.truncate(usize::try_from(n).unwrap_or(0));
    groups.into_iter().map(|g| g as u32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Access;

    #[test]
    fn names_accounts_and_groups() {
        assert_eq!(user_name(0).as_deref(), Some("root"));
        assert_eq!(user_id("root"), Some(0));
        assert_eq!(user_id("no such account"), None);
        assert_eq!(group_name(80).as_deref(), Some("admin"));
        let own = ProcessHandle::open(std::process::id(), Access::QUERY).unwrap();
        let report = own.token_report().unwrap();
        assert!(!report.groups.is_empty());
        assert_eq!(home_of(0), Some("/var/root".into()));
    }
}
