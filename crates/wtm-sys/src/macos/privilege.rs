use crate::Result;

/// Whether this process may look into every other one: whether it is root.
pub fn enable_debug_privilege() -> Result<bool> {
    crate::shell::is_elevated()
}
