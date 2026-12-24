//! Safe wrappers over the Win32 / NT APIs used by RustMTM.
//!
//! This is the only crate in the workspace that contains `unsafe` code.

#![cfg(any(windows, target_os = "macos"))]

// Each module has the same public interface on both systems. The macOS
// implementations live in `macos/`; what macOS has no counterpart for
// returns [`Error::Unsupported`] (or nothing) there.

#[cfg_attr(target_os = "macos", path = "macos/collate.rs")]
pub mod collate;
#[cfg_attr(target_os = "macos", path = "macos/control.rs")]
pub mod control;
#[cfg_attr(target_os = "macos", path = "macos/cpu.rs")]
pub mod cpu;
#[cfg_attr(target_os = "macos", path = "macos/cpu_info.rs")]
pub mod cpu_info;
#[cfg_attr(target_os = "macos", path = "macos/disk.rs")]
pub mod disk;
#[cfg_attr(target_os = "macos", path = "macos/disktrace.rs")]
pub mod disktrace;
#[cfg_attr(target_os = "macos", path = "macos/dpapi.rs")]
pub mod dpapi;
#[cfg_attr(target_os = "macos", path = "macos/ending.rs")]
pub mod ending;
#[cfg_attr(target_os = "macos", path = "macos/environment.rs")]
pub mod environment;
#[cfg_attr(target_os = "macos", path = "macos/error.rs")]
mod error;
#[cfg_attr(target_os = "macos", path = "macos/etw.rs")]
pub mod etw;
#[cfg_attr(target_os = "macos", path = "macos/explorer.rs")]
pub mod explorer;
#[cfg(windows)]
mod fasthash;
#[cfg(target_os = "macos")]
#[path = "macos/ffi.rs"]
mod ffi;
#[cfg_attr(target_os = "macos", path = "macos/file_dialog.rs")]
pub mod file_dialog;
#[cfg_attr(target_os = "macos", path = "macos/file_locks.rs")]
pub mod file_locks;
#[cfg_attr(target_os = "macos", path = "macos/firewall.rs")]
pub mod firewall;
#[cfg_attr(target_os = "macos", path = "macos/gpu.rs")]
pub mod gpu;
#[cfg_attr(target_os = "macos", path = "macos/gpu_perf.rs")]
pub mod gpu_perf;
#[cfg(windows)]
mod handle;
#[cfg_attr(target_os = "macos", path = "macos/handles.rs")]
pub mod handles;
#[cfg_attr(target_os = "macos", path = "macos/hotkey.rs")]
pub mod hotkey;
#[cfg_attr(target_os = "macos", path = "macos/http.rs")]
pub mod http;
#[cfg_attr(target_os = "macos", path = "macos/icon.rs")]
pub mod icon;
#[cfg_attr(target_os = "macos", path = "macos/image_metadata.rs")]
pub mod image_metadata;
#[cfg_attr(target_os = "macos", path = "macos/job.rs")]
pub mod job;
#[cfg_attr(target_os = "macos", path = "macos/memory.rs")]
pub mod memory;
#[cfg_attr(target_os = "macos", path = "macos/memory_map.rs")]
pub mod memory_map;
#[cfg_attr(target_os = "macos", path = "macos/mitigation.rs")]
pub mod mitigation;
#[cfg_attr(target_os = "macos", path = "macos/modules.rs")]
pub mod modules;
#[cfg_attr(target_os = "macos", path = "macos/net.rs")]
pub mod net;
#[cfg_attr(target_os = "macos", path = "macos/net_info.rs")]
pub mod net_info;
#[cfg_attr(target_os = "macos", path = "macos/nettrace.rs")]
pub mod nettrace;
#[cfg(windows)]
mod ntapi;
#[cfg_attr(target_os = "macos", path = "macos/nvme_health.rs")]
pub mod nvme_health;
#[cfg_attr(target_os = "macos", path = "macos/physical_disk.rs")]
pub mod physical_disk;
#[cfg_attr(target_os = "macos", path = "macos/pipe.rs")]
pub mod pipe;
#[cfg_attr(target_os = "macos", path = "macos/pipe_http.rs")]
pub mod pipe_http;
#[cfg_attr(target_os = "macos", path = "macos/power.rs")]
pub mod power;
#[cfg_attr(target_os = "macos", path = "macos/privilege.rs")]
pub mod privilege;
#[cfg_attr(target_os = "macos", path = "macos/process.rs")]
pub mod process;
#[cfg_attr(target_os = "macos", path = "macos/recycle_bin.rs")]
pub mod recycle_bin;
#[cfg(windows)]
pub mod registry;
#[cfg_attr(target_os = "macos", path = "macos/security.rs")]
pub mod security;
#[cfg_attr(target_os = "macos", path = "macos/services.rs")]
pub mod services;
#[cfg_attr(target_os = "macos", path = "macos/sessions.rs")]
pub mod sessions;
#[cfg_attr(target_os = "macos", path = "macos/shell.rs")]
pub mod shell;
#[cfg_attr(target_os = "macos", path = "macos/smbios.rs")]
pub mod smbios;
/// macOS only: Windows has its hardware provider for this.
#[cfg(target_os = "macos")]
#[path = "macos/smc.rs"]
pub mod smc;
#[cfg_attr(target_os = "macos", path = "macos/spawn.rs")]
pub mod spawn;
#[cfg_attr(target_os = "macos", path = "macos/system.rs")]
pub mod system;
#[cfg_attr(target_os = "macos", path = "macos/threads.rs")]
pub mod threads;
#[cfg_attr(target_os = "macos", path = "macos/token.rs")]
pub mod token;
#[cfg_attr(target_os = "macos", path = "macos/volumes.rs")]
pub mod volumes;
#[cfg_attr(target_os = "macos", path = "macos/waits.rs")]
pub mod waits;
#[cfg_attr(target_os = "macos", path = "macos/window.rs")]
pub mod window;

/// macOS only.
#[cfg(target_os = "macos")]
#[path = "macos/dock.rs"]
pub mod dock;

/// macOS only.
#[cfg(target_os = "macos")]
#[path = "macos/plist.rs"]
pub mod plist;

/// macOS only: stand-ins for what the standard library has on Windows.
#[cfg(target_os = "macos")]
#[path = "macos/windowless.rs"]
pub mod windowless;

pub use error::{Error, Result};

/// What a function macOS has no counterpart for returns.
#[cfg(target_os = "macos")]
pub(crate) fn unsupported() -> Error {
    Error::Unsupported
}

/// `String::from_utf16_lossy` with room for the common all-ASCII case
/// reserved up front: that one grows from half the length, so most short
/// strings (process names, paths) were allocated twice.
#[cfg(windows)]
pub(crate) fn utf16_lossy(units: &[u16]) -> String {
    let mut s = String::with_capacity(units.len());
    s.extend(
        char::decode_utf16(units.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
    s
}

/// The user's preferred language, among those the first release shipped.
#[cfg(target_os = "macos")]
pub fn system_ui_language() -> String {
    let first = ffi::preferred_language().unwrap_or_default();
    let code = first.split(['-', '_']).next().unwrap_or_default();
    match code {
        "tr" | "de" | "fr" | "es" => code,
        _ => "en",
    }
    .to_owned()
}

/// The user's Windows UI language, independent of regional number formats.
#[cfg(windows)]
pub fn system_ui_language() -> String {
    // SAFETY: GetUserDefaultUILanguage takes no pointers or owned resources.
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    match language & 0x03ff {
        0x1f => "tr",
        0x07 => "de",
        0x0c => "fr",
        0x0a => "es",
        _ => "en",
    }
    .to_owned()
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn utf16_lossy_matches_std_in_one_allocation() {
        let cases: [&[u16]; 4] = [
            &[],
            &[0x61, 0x62, 0x63],
            // Non-ASCII, a surrogate pair and a lone surrogate.
            &[0x00e7, 0xd83d, 0xde00, 0xd800, 0x41],
            &[0xdc00],
        ];
        for units in cases {
            assert_eq!(super::utf16_lossy(units), String::from_utf16_lossy(units));
        }
        let ascii: Vec<u16> = "explorer.exe".encode_utf16().collect();
        assert_eq!(super::utf16_lossy(&ascii).capacity(), ascii.len());
    }
}
