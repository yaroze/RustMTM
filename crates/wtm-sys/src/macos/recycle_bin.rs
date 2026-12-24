//! The Trash of the signed-in user.

use std::path::Path;

use crate::{Error, Result};

/// Current item count and total size in the Trash.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecycleBinStats {
    pub bytes: u64,
    pub items: u64,
}

/// Files looked at most.
const MOST: usize = 500_000;

/// The total size and top-level item count. macOS shows the Trash only to
/// programs with Full Disk Access.
pub fn query_recycle_bin() -> Result<RecycleBinStats> {
    let home = std::env::var_os("HOME").ok_or_else(crate::unsupported)?;
    stats(&Path::new(&home).join(".Trash"))
}

fn stats(trash: &Path) -> Result<RecycleBinStats> {
    use std::os::unix::fs::MetadataExt;
    let mut out = RecycleBinStats::default();
    let mut left = MOST;
    let mut folders = vec![trash.to_owned()];
    while let Some(folder) = folders.pop() {
        let top = folder == trash;
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(source) if top => {
                return Err(Error::Os {
                    call: "reading the Trash",
                    source,
                });
            }
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if left == 0 {
                return Ok(out);
            }
            left -= 1;
            if top && entry.file_name() == ".DS_Store" {
                continue;
            }
            out.items += u64::from(top);
            // Of the link itself, not what it points to.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                out.bytes += meta.blocks() * 512;
            }
        }
    }
    Ok(out)
}

/// Asks Finder to empty the Trash.
pub fn empty_recycle_bin() -> Result<()> {
    let failed = |source| Error::Os {
        call: "emptying the Trash",
        source,
    };
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "tell application \"Finder\" to empty trash"])
        .output()
        .map_err(failed)?;
    if output.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(failed(std::io::Error::other(why)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_top_level_items_and_all_bytes() {
        let dir = std::env::temp_dir().join(format!("wtm-trash-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/c"), [1; 5000]).unwrap();
        std::fs::write(dir.join("d"), [1; 10]).unwrap();
        std::fs::write(dir.join(".DS_Store"), [1; 10]).unwrap();
        let s = stats(&dir).unwrap();
        assert_eq!(s.items, 2);
        assert!(s.bytes >= 5010);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
