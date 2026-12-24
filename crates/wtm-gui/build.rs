//! Embeds the icon and version information in the Windows executable. For
//! macOS, writes the translations without the texts only Windows shows.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/rustwtm.ico");
    println!("cargo:rerun-if-changed=locales");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        mac_locales();
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/rustwtm.ico")
        .set("ProductName", "RustMTM")
        .set("FileDescription", "RustMTM task manager")
        .set("CompanyName", "OXOGNET OÜ")
        .set(
            "LegalCopyright",
            "MIT licensed. See LICENSE for copyright notices. Maintained by OXOGNET OÜ, Estonia.",
        );
    res.compile().expect("embedding the Windows resources");
}

/// What only texts of the Windows program name. "Windows" alone is the
/// button that lists a program's windows.
const WINDOWS_ONLY: [&str; 21] = [
    "Windows",
    "Task Manager",
    "Explorer",
    "Defender",
    "ower plan",
    "ower-plan",
    ".exe",
    "Registry",
    "UAC",
    "WinGet",
    "Microsoft Store",
    "MSI",
    "job object",
    "DISM",
    "SFC",
    "taskbar",
    "Ctrl+Shift+Esc",
    "Recycle Bin",
    "Winsock",
    "CPU Sets",
    "oxog.net",
];

/// Whole texts of what macOS does not offer, so the Mac program never shows
/// them.
const NOT_ON_MAC: &[&str] = &[
    // Ending or disconnecting another session.
    "Disconnect",
    "Sign off",
    "Sign out…",
    "Signed out",
    "Programs keep running; the user can sign in again",
    "Closes the user's programs",
    "Their programs keep running; they can sign in again to continue.",
    "Their programs close and unsaved work is lost.",
    // What a program's threads wait for.
    "Analyze wait chain",
    "What the program's blocked threads are waiting for, across processes",
    "Show it and analyze its wait chain",
    "Earlier analyses are still waiting on programs that do not answer. Try again in a minute.",
    "Deadlock: threads wait for each other and will never continue.",
    "{0} threads, {1} blocked, {2} with a wait chain",
    "{0} threads could not be analyzed in time",
    "The analysis stopped before it finished; these counts are partial.",
    "blocked",
    "no access",
    "thread {0} (PID {1}) {2}",
    "critical section",
    "window message",
    "mutex",
    "thread exit",
    "process exit",
    "COM activation",
    "network socket",
    "network share (SMB)",
    // Process columns.
    "I/O reads",
    "I/O writes",
    "I/O other",
    "I/O other bytes",
    "I/O priority",
    "Package name",
    // A memory dump of a program.
    "Create memory dump file",
    "A full dump in your Temp folder, for debugging a hang or crash",
    // Where a thread started.
    "Start address",
    // The shortcut that works in every program.
    "Global show / hide shortcut",
    // The files a disk trace sees.
    "Files being read and written",
    "Collecting the files read and written…",
    "No disk reads or writes in the last seconds.",
    "Which files are read and written needs the RustMTM service or administrator rights.",
    "(name not known yet)",
];

fn mac_locales() {
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    for entry in std::fs::read_dir("locales").expect("the locales folder") {
        let path = entry.expect("a locale").path();
        let text = std::fs::read_to_string(&path).expect("a readable locale");
        let mut texts: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&text).expect("a valid locale");
        for key in NOT_ON_MAC {
            assert!(texts.contains_key(*key), "{}: no {key}", path.display());
        }
        texts.retain(|key, _| {
            key == "Windows"
                || !(NOT_ON_MAC.contains(&key.as_str())
                    || WINDOWS_ONLY.iter().any(|w| key.contains(w)))
        });
        let name = path.file_name().expect("a file name");
        std::fs::write(
            Path::new(&out).join(name),
            serde_json::to_string(&texts).expect("serializable"),
        )
        .expect("writing a locale");
    }
}
