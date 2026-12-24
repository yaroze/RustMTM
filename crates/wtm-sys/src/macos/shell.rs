//! Starting programs, optionally as root.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::{Error, Result};

/// The folder of the system's own programs.
pub fn system_directory() -> Result<std::path::PathBuf> {
    Ok("/usr/bin".into())
}

/// Whether the current process runs as root.
pub fn is_elevated() -> Result<bool> {
    // SAFETY: always succeeds.
    Ok(unsafe { libc::geteuid() } == 0)
}

/// The arguments in a command line, with double quotes around those with
/// spaces, as the callers write them.
fn arguments(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => {
                chars.next();
                current.get_or_insert_default().push('"');
            }
            '"' => {
                quoted = !quoted;
                current.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => out.extend(current.take()),
            c => current.get_or_insert_default().push(c),
        }
    }
    out.extend(current);
    out
}

/// `text` as one word of a shell command.
fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn is_program(file: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    Path::new(file)
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Opens `file` (a program, document, folder, app or URL) with
/// `parameters`, as Finder would. `elevated` runs it as root after macOS
/// asked for an administrator's password; declining that fails with
/// [`Error::Cancelled`].
pub fn launch(file: &str, parameters: &str, elevated: bool) -> Result<()> {
    if file.is_empty() || file.starts_with('-') {
        return Err(Error::errno("starting the program", libc::ENOENT));
    }
    let args = arguments(parameters);
    let opened = !is_program(file);
    let mut command = if !opened {
        let mut c = Command::new(file);
        c.args(&args);
        c
    } else {
        let mut c = Command::new("/usr/bin/open");
        c.arg(file);
        if !args.is_empty() {
            c = Command::new("/usr/bin/open");
            c.arg("-a").arg(file).arg("--args").args(&args);
        }
        c
    };
    if elevated && !is_elevated()? {
        let words: Vec<String> = std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|w| shell_word(&w.to_string_lossy()))
            .collect();
        return run_as_root(&format!("{} >/dev/null 2>&1 &", words.join(" ")));
    }
    if opened {
        // `open` ends at once and says whether there was something to open.
        let output = command
            .stdin(Stdio::null())
            .output()
            .map_err(failed_to_start)?;
        if output.status.success() {
            return Ok(());
        }
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.lines().next().unwrap_or("open failed").to_owned();
        return Err(failed_to_start(std::io::Error::other(reason)));
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed_to_start)?;
    reap(child);
    Ok(())
}

fn failed_to_start(source: std::io::Error) -> Error {
    Error::Os {
        call: "starting the program",
        source,
    }
}

/// Collects a child's exit status when it ends, so it leaves no zombie.
fn reap(mut child: std::process::Child) {
    let _ = std::thread::Builder::new()
        .name("reaper".into())
        .stack_size(64 * 1024)
        .spawn(move || child.wait());
}

/// Runs a shell command as root, after macOS asked for the password.
pub fn run_as_root(command: &str) -> Result<()> {
    const SCRIPT: [&str; 3] = [
        "on run argv",
        "do shell script (item 1 of argv) with administrator privileges",
        "end run",
    ];
    let output = Command::new("/usr/bin/osascript")
        .args(SCRIPT.iter().flat_map(|line| ["-e", line]))
        .arg(command)
        .stdin(Stdio::null())
        .output()
        .map_err(|source| Error::Os {
            call: "osascript",
            source,
        })?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    // userCanceledErr.
    if error.contains("(-128)") {
        return Err(Error::Cancelled);
    }
    Err(Error::Os {
        call: "running as administrator",
        source: std::io::Error::other(error.trim().to_owned()),
    })
}

/// Like `launch`; helper commands have no window here either.
pub fn launch_hidden(file: &str, parameters: &str) -> Result<()> {
    launch(file, parameters, false)
}

/// Opens `file` with the signed-in user's rights. Root cannot do that
/// faithfully here, so it is refused.
pub fn launch_as_desktop_user(file: &str, parameters: &str) -> Result<()> {
    if is_elevated()? {
        return Err(crate::unsupported());
    }
    launch(file, parameters, false)
}

/// How long a program may take to start.
pub const DESKTOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Starting a program never waits here.
pub fn is_timeout(_error: &Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_quotes() {
        assert_eq!(arguments(r#"a "b c" "" d\"e"#), ["a", "b c", "", "d\"e"]);
        assert!(arguments("  ").is_empty());
        assert_eq!(shell_word("it's"), r"'it'\''s'");
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("printf %s {}", shell_word("a'b $HOME `x`"))])
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"a'b $HOME `x`");
    }
}
