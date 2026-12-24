//! Per-thread details for a process's Threads view.

use crate::Result;

/// Where a thread started: macOS tells only a debugger.
pub fn win32_start_address(_tid: u32) -> Result<u64> {
    Err(crate::unsupported())
}

/// The calling thread's ID, cut to 32 bits like everywhere here.
pub fn current_thread_id() -> u32 {
    let mut id = 0u64;
    // SAFETY: 0 is the calling thread; room for its ID.
    unsafe { libc::pthread_threadid_np(0, &mut id) };
    id as u32
}

/// A loaded module's address range, for naming code addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRange {
    pub name: String,
    pub base: u64,
    pub size: u64,
}

/// `address` as "module+0xoffset" when it lies inside one of `modules`,
/// otherwise as a plain hexadecimal address.
pub fn symbolize(address: u64, modules: &[ModuleRange]) -> String {
    modules
        .iter()
        .find(|m| address >= m.base && address - m.base < m.size)
        .map_or_else(
            || format!("0x{address:x}"),
            |m| format!("{}+0x{:x}", m.name, address - m.base),
        )
}

/// Why a thread waits; [`crate::process`] tells only whether it is suspended,
/// with Windows' number for that.
pub fn wait_reason_name(reason: u32) -> String {
    match reason {
        5 => "Suspended".to_owned(),
        0 => String::new(),
        other => other.to_string(),
    }
}
