//! Trace session names. Tracers here are child processes, which end with
//! their owner, so there are no orphans to clean up.

/// A name for this process's trace: `{prefix}-{pid}`.
pub fn owned_name(prefix: &str) -> String {
    format!("{prefix}-{}", std::process::id())
}

pub fn stop_orphans(_prefix: &str) {}
