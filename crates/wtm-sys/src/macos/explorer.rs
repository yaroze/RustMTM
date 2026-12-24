//! Restarting Finder, which shows the desktop.

use std::time::Duration;

use crate::process::ProcessSnapshotter;

/// The process showing the desktop, if one does.
pub fn desktop_pid() -> Option<u32> {
    // SAFETY: always succeeds.
    let own = unsafe { libc::getuid() };
    ProcessSnapshotter::new()
        .snapshot()
        .ok()?
        .into_iter()
        .find(|p| p.name == "Finder" && p.session_id == own)
        .map(|p| p.pid)
}

/// How a restart ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restarted {
    /// The old one closed when asked, and the new one runs.
    Closed,
    /// The old one did not close in time and was ended.
    Ended,
    /// The system started the new one by itself.
    RestoredByWindows,
}

const ASK_TIMEOUT: Duration = Duration::from_secs(6);
const STEP: Duration = Duration::from_millis(200);

/// Restarts Finder: launchd starts it again when it ends. Blocks for up to
/// about ten seconds.
pub fn restart() -> std::result::Result<Restarted, String> {
    let old = desktop_pid().ok_or("Finder is not running.")?;
    // SAFETY: asks one process to end.
    if unsafe { libc::kill(old as i32, libc::SIGTERM) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut outcome = Restarted::Closed;
    if crate::spawn::wait_for_exit(old, ASK_TIMEOUT) == Some(false) {
        crate::spawn::terminate(old).map_err(|e| e.to_string())?;
        outcome = Restarted::Ended;
    }
    for _ in 0..15 {
        std::thread::sleep(STEP);
        if desktop_pid().is_some_and(|new| new != old) {
            return Ok(outcome);
        }
    }
    crate::shell::launch("/System/Library/CoreServices/Finder.app", "", false)
        .map_err(|e| e.to_string())?;
    Ok(outcome)
}
