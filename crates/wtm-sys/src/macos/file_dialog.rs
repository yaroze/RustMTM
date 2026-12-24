//! The Save As dialog.

use std::path::PathBuf;
use std::process::Command;

use crate::{Error, Result};

/// A file type offered in the dialog, e.g. `("Text file", "*.txt")`.
pub struct FileType<'a> {
    pub name: &'a str,
    pub pattern: &'a str,
}

/// Asks where to save a file; it blocks the calling thread until the user
/// answers, so call it off the UI thread. `Ok(None)` when the user cancels.
/// macOS asks before overwriting an existing file.
pub fn save_as(
    _owner: isize,
    title: &str,
    file_name: &str,
    _default_extension: &str,
    _types: &[FileType<'_>],
) -> Result<Option<PathBuf>> {
    const SCRIPT: [&str; 3] = [
        "on run argv",
        "POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))",
        "end run",
    ];
    let failed = |source| Error::Os {
        call: "the Save As dialog",
        source,
    };
    let output = Command::new("/usr/bin/osascript")
        .args(SCRIPT.iter().flat_map(|line| ["-e", line]))
        .args(["--", title, file_name])
        .output()
        .map_err(failed)?;
    if output.status.success() {
        let path = String::from_utf8_lossy(&output.stdout);
        return Ok(Some(path.trim_end_matches('\n').into()));
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("(-128)") {
        Ok(None)
    } else {
        Err(failed(std::io::Error::other(error.trim().to_owned())))
    }
}
