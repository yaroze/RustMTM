//! Waiting for and ending processes. Starting them under another parent has
//! no counterpart on macOS.

use std::path::Path;
use std::time::Duration;

use crate::Result;
use crate::control::{Access, ProcessHandle};

/// A process this module started.
#[derive(Debug)]
pub struct Spawned {
    pub pid: u32,
}

/// Windows can start a program past a debugger set for it; here none can be
/// set.
pub fn bypassing_debugger(_application: &Path, _arguments: &str) -> Result<Spawned> {
    Err(crate::unsupported())
}

/// Waits up to `timeout` for process `pid` to end. `Some(true)` when it
/// ended, `Some(false)` when it still runs, `None` when it cannot be watched.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> Option<bool> {
    ProcessHandle::open(pid, Access::SYNCHRONIZE)
        .and_then(|h| h.wait_exit(timeout))
        .ok()
}

/// Ends process `pid`.
pub fn terminate(pid: u32) -> Result<()> {
    ProcessHandle::open(pid, Access::TERMINATE)?.terminate(0)
}
