//! Processes RustMTM must never kill, suspend or throttle.

/// Core OS processes. Matched case-insensitively against the image name.
/// Name matching errs on the side of safety: an impostor `csrss.exe` is also
/// left alone until path verification lands with the governor.
#[cfg(windows)]
const PROTECTED_NAMES: &[&str] = &[
    "System Idle Process",
    "System",
    "Secure System",
    "Registry",
    "Memory Compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "LsaIso.exe",
    "dwm.exe",
    "fontdrvhost.exe",
];

/// Without these the Mac restarts, or the user is signed out.
#[cfg(not(windows))]
const PROTECTED_NAMES: &[&str] = &[
    "kernel_task",
    "launchd",
    "WindowServer",
    "loginwindow",
    "logd",
    "configd",
    "opendirectoryd",
    "securityd",
    "trustd",
    "coreauthd",
    "notifyd",
    "watchdogd",
    "powerd",
    "runningboardd",
    "thermalmonitord",
];

/// The names RustMTM's own programs run under.
#[cfg(windows)]
pub const OWN_IMAGES: [&str; 3] = ["rustwtm.exe", "wtm.exe", "wtm-service.exe"];
#[cfg(not(windows))]
pub const OWN_IMAGES: [&str; 4] = ["rustmtm", "mtm", "mtm-service", "mtm-hardware"];

/// Whether `pid` is the kernel, or what the system cannot run without.
fn is_kernel(pid: u32) -> bool {
    pid == 0 || pid == if cfg!(windows) { 4 } else { 1 }
}

/// Why a policy acting on its own (kill list, rules, governor, game mode,
/// insights) must never end or suspend a process called `name`, which a
/// person may still do by hand: a service host takes Windows services with
/// it (DcomLaunch's forces a restart), and RustMTM's own programs are the
/// way back.
pub fn automatic_end_blocked(name: &str) -> Option<&'static str> {
    const SERVICE_HOSTS: [&str; 1] = ["svchost.exe"];
    // Debug builds keep the rule everywhere: tests of other crates cover it.
    if cfg!(any(windows, debug_assertions))
        && SERVICE_HOSTS.iter().any(|n| n.eq_ignore_ascii_case(name))
    {
        Some("it hosts system services")
    } else if OWN_IMAGES.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        Some("it is part of RustMTM")
    } else {
        None
    }
}

/// Returns why `pid`/`name` is protected, or `None` if it may be controlled.
pub fn protection_reason(pid: u32, name: &str) -> Option<&'static str> {
    if is_kernel(pid) {
        return Some("kernel process");
    }
    if pid == std::process::id() {
        return Some("RustMTM itself");
    }
    PROTECTED_NAMES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(name))
        .then_some(if cfg!(windows) {
            "core Windows process"
        } else {
            "core macOS process"
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn protects_what_macos_needs() {
        assert!(protection_reason(1, "launchd").is_some());
        assert!(protection_reason(999_999, "WindowServer").is_some());
        assert!(protection_reason(4, "x").is_none());
        assert!(automatic_end_blocked("mtm-service").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn policies_never_end_service_hosts_or_rustmtm() {
        assert!(automatic_end_blocked("SVCHOST.EXE").is_some());
        assert!(automatic_end_blocked("wtm-service.exe").is_some());
        assert!(automatic_end_blocked("chrome.exe").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn protects_core_processes() {
        assert!(protection_reason(0, "").is_some());
        assert!(protection_reason(4, "System").is_some());
        assert!(protection_reason(999_999, "CSRSS.EXE").is_some());
        assert!(protection_reason(std::process::id(), "x").is_some());
        assert!(protection_reason(999_999, "notepad.exe").is_none());
    }
}
