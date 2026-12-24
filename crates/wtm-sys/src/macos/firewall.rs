//! Cutting a program off the network. The firewall of macOS filters by
//! address and port, or incoming connections only, never one program's
//! traffic both ways, so it is not offered.

use crate::Result;

/// The rule group, as Windows' firewall settings show it.
pub const GROUP: &str = "RustMTM";

pub fn block(_path: &str) -> Result<()> {
    Err(crate::unsupported())
}

pub fn unblock(_path: &str) -> Result<()> {
    Err(crate::unsupported())
}

pub fn unblock_all() -> Result<usize> {
    Ok(0)
}

pub fn blocked() -> Result<Vec<String>> {
    Ok(Vec::new())
}
