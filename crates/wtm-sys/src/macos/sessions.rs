//! Login sessions: who is signed in, at the screen and in terminals.

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Active,
    Connected,
    ConnectQuery,
    Shadow,
    Disconnected,
    Idle,
    Listen,
    Reset,
    Down,
    Init,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: u32,
    pub station: String,
    /// Empty for sessions without a logged-on user (e.g. session 0).
    pub user: String,
    pub domain: String,
    pub state: SessionState,
}

/// `getutxent` walks one table shared by the whole process.
static TABLE: Mutex<()> = Mutex::new(());

/// The signed-in accounts, one session each: the one at the screen
/// ("console") active, others with their terminal. The ID is the account's,
/// as in [`crate::process::RawProcess::session_id`].
pub fn sessions() -> Result<Vec<Session>> {
    let _table = TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut out: Vec<Session> = Vec::new();
    // SAFETY: the walk is ours alone while the lock is held, and each entry
    // is read before the next call.
    unsafe {
        libc::setutxent();
        while let Some(entry) = libc::getutxent().as_ref() {
            if entry.ut_type != libc::USER_PROCESS {
                continue;
            }
            let user = crate::ffi::chars(&entry.ut_user);
            let station = crate::ffi::chars(&entry.ut_line);
            let Some(id) = crate::token::user_id(&user) else {
                continue;
            };
            match out.iter_mut().find(|s| s.id == id) {
                Some(s) if station == "console" => s.station = station,
                Some(_) => {}
                None => out.push(Session {
                    id,
                    station,
                    user,
                    domain: String::new(),
                    state: SessionState::Active,
                }),
            }
        }
        libc::endutxent();
    }
    Ok(out)
}

pub fn disconnect(_session: u32) -> Result<()> {
    Err(crate::unsupported())
}

/// Longest title and text sent, in characters.
pub const MESSAGE_TITLE_MAX: usize = 256;

pub const MESSAGE_TEXT_MAX: usize = 4096;

/// Whether [`send_message`] can reach `session`: only this account's own.
pub fn can_message(session: u32) -> bool {
    // SAFETY: always succeeds.
    session == unsafe { libc::getuid() }
}

/// Shows a message with `title` and `text`, without waiting for the user to
/// close it. Only this account's own session can be reached.
pub fn send_message(session: u32, title: &str, text: &str) -> Result<()> {
    const SCRIPT: [&str; 3] = [
        "on run argv",
        "display dialog (item 2 of argv) with title (item 1 of argv) buttons {\"OK\"} default button 1",
        "end run",
    ];
    if !can_message(session) {
        return Err(crate::unsupported());
    }
    let bounded = |s: &str, max| s.chars().take(max).collect::<String>();
    let mut child = std::process::Command::new("/usr/bin/osascript")
        .args(SCRIPT.iter().flat_map(|line| ["-e", line]))
        .arg("--")
        .arg(bounded(title, MESSAGE_TITLE_MAX))
        .arg(bounded(text, MESSAGE_TEXT_MAX))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|source| crate::Error::Os {
            call: "osascript",
            source,
        })?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn log_off(_session: u32) -> Result<()> {
    Err(crate::unsupported())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_own_account_can_be_sent_a_message() {
        // SAFETY: always succeeds.
        let me = unsafe { libc::getuid() };
        assert!(super::can_message(me));
        assert!(!super::can_message(me + 1));
        assert!(super::send_message(me + 1, "title", "text").is_err());
    }

    #[test]
    fn lists_sessions_once_per_account() {
        let list = super::sessions().unwrap();
        for (i, s) in list.iter().enumerate() {
            assert!(!s.user.is_empty());
            assert!(!list[..i].iter().any(|o| o.id == s.id));
        }
    }
}
