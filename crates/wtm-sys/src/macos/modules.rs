//! The files a process has mapped as code, and who signed a file.
//! Signatures are read by Apple's own `codesign`, offline.

use std::process::{Command, Stdio};

use crate::ffi::{self, u32_at, u64_at};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Module {
    pub name: String,
    pub path: String,
    /// Bytes mapped into the process.
    pub size: u64,
    /// Where it is mapped.
    pub base: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Signature {
    Signed {
        signer: Option<String>,
        /// Signed through a Windows catalog rather than inside the file.
        catalog: bool,
    },
    Unsigned,
    /// Signed, but the signature does not hold (tampered, untrusted root).
    Invalid(String),
}

/// `PROC_PIDREGIONPATHINFO` and the parts of its answer used here: a
/// `proc_regioninfo` followed by a `vnode_info_path`.
const PROC_PIDREGIONPATHINFO: i32 = 8;
const REGION_INFO_SIZE: usize = 96;
const REGION_ADDRESS: usize = 80;
const REGION_LENGTH: usize = 88;
const VNODE_INFO_SIZE: usize = 152;
const PATH_SIZE: usize = 1024;
const EXECUTE: u32 = 4;
/// Regions looked at; a browser has a few thousand.
const MOST_REGIONS: usize = 100_000;

/// Files mapped as code into `pid`, started at `create_time` (0: not
/// checked), the executable first. System libraries come from the shared
/// cache, which has no file per library, so they are not listed.
pub fn process_modules(pid: u32, create_time: i64) -> crate::Result<Vec<Module>> {
    let entry = crate::process::lookup(pid)?;
    if create_time != 0 && entry.create_time != create_time {
        return Err(crate::Error::Reused { pid });
    }
    let program = ffi::pid_path(pid)?;
    let mut out: Vec<Module> = Vec::new();
    let mut at = 0u64;
    for i in 0..MOST_REGIONS {
        let size = REGION_INFO_SIZE + VNODE_INFO_SIZE + PATH_SIZE;
        let region = match ffi::pid_info_bytes(pid, PROC_PIDREGIONPATHINFO, at, size) {
            Ok(r) => r,
            Err(e) if i == 0 => return Err(e),
            // Past the last region.
            Err(_) => break,
        };
        let (Some(protection), Some(base), Some(length)) = (
            u32_at(&region, 0),
            u64_at(&region, REGION_ADDRESS),
            u64_at(&region, REGION_LENGTH),
        ) else {
            break;
        };
        let Some(next) = base.checked_add(length).filter(|n| *n > at) else {
            break;
        };
        at = next;
        let path = ffi::text(
            region
                .get(REGION_INFO_SIZE + VNODE_INFO_SIZE..)
                .unwrap_or_default(),
        );
        if path.is_empty() {
            continue;
        }
        if let Some(m) = out.iter_mut().find(|m| m.path == path) {
            m.size += length;
        } else if protection & EXECUTE != 0 {
            out.push(Module {
                name: path.rsplit('/').next().unwrap_or(&path).to_owned(),
                path,
                size: length,
                base,
            });
        }
    }
    out.sort_by_key(|m| m.path != program);
    Ok(out)
}

/// What `codesign -dvv` prints about a file (to standard error).
fn describe(path: &str) -> Option<String> {
    let out = codesign(&["-dvv"], path)?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stderr).into_owned())
}

fn codesign(options: &[&str], path: &str) -> Option<std::process::Output> {
    // Only absolute paths: a leading dash would be read as an option.
    if !path.starts_with('/') {
        return None;
    }
    Command::new("/usr/bin/codesign")
        .args(options)
        .arg(path)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .ok()
}

/// The first `Authority=` line: the certificate that signed.
fn authority(description: &str) -> Option<String> {
    description
        .lines()
        .find_map(|l| l.strip_prefix("Authority="))
        .map(str::to_owned)
}

/// Who signed the file at `path`, offline.
pub fn signature(path: &str) -> Signature {
    match file_trust(path) {
        FileTrust::Signed => Signature::Signed {
            signer: describe(path).and_then(|d| authority(&d)),
            catalog: false,
        },
        FileTrust::Unsigned => Signature::Unsigned,
        FileTrust::Altered => Signature::Invalid("changed after it was signed".into()),
        FileTrust::Untrusted => Signature::Invalid("signed without a certificate".into()),
        FileTrust::Unknown => Signature::Invalid("the signature cannot be read".into()),
    }
}

/// What a file's signature says beyond doubt, offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileTrust {
    Signed,
    Unsigned,
    /// Its contents are not the ones that were signed.
    Altered,
    /// Signed, but this Mac does not trust who signed it: a self-made or
    /// distrusted certificate, or an authority it does not know.
    Untrusted,
    /// Cannot be told: the file cannot be read, or its certificates cannot
    /// be followed offline.
    Unknown,
}

/// Like [`signature`], but keeps "cannot tell" apart from "unsigned" and
/// from a bad signature. Programs built on this Mac carry an ad-hoc
/// signature, which names nobody: they count as unsigned.
pub fn file_trust(path: &str) -> FileTrust {
    // Everything on the sealed system volume is Apple's.
    if [
        "/System/",
        "/usr/bin/",
        "/usr/sbin/",
        "/usr/libexec/",
        "/bin/",
        "/sbin/",
    ]
    .iter()
    .any(|p| path.starts_with(p))
        && !path.contains("/../")
        && !path.starts_with("/System/Volumes/Data/")
    {
        return FileTrust::Signed;
    }
    let Some(out) = codesign(&["--verify", "--ignore-resources"], path) else {
        return FileTrust::Unknown;
    };
    if out.status.success() {
        return match describe(path) {
            Some(d) if d.contains("Signature=adhoc") => FileTrust::Unsigned,
            Some(d) if authority(&d).is_some() => FileTrust::Signed,
            Some(_) => FileTrust::Untrusted,
            None => FileTrust::Unknown,
        };
    }
    let error = String::from_utf8_lossy(&out.stderr);
    if error.contains("not signed at all") {
        FileTrust::Unsigned
    } else if error.contains("invalid signature") || error.contains("modified") {
        FileTrust::Altered
    } else if error.contains("CSSMERR_TP") {
        FileTrust::Untrusted
    } else {
        FileTrust::Unknown
    }
}

/// App packages are Windows only.
pub fn in_signed_package(_full_name: &str, _path: &str) -> bool {
    false
}

/// Who signed a file inside it (not through a catalog), offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer {
    /// The certificate's simple display name, such as `Microsoft Corporation`.
    pub name: String,
    /// The certificate's whole subject as X.500 text, such as
    /// `CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, …`:
    /// the identity a certificate authority validated.
    pub subject: String,
}

/// The signer of the file at `path`. `Ok(None)`: not signed.
pub fn embedded_signer(path: &str) -> Result<Option<Signer>, String> {
    match signature(path) {
        Signature::Signed { signer, .. } => Ok(signer.map(|name| Signer {
            subject: name.clone(),
            name,
        })),
        Signature::Unsigned => Ok(None),
        Signature::Invalid(why) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_program_is_the_first_module() {
        let m = process_modules(std::process::id(), 0).unwrap();
        let me = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(std::path::Path::new(&m[0].path), me);
        assert!(m[0].size > 0 && m[0].base > 0);
    }

    #[test]
    fn judges_signatures() {
        assert_eq!(file_trust("/bin/ls"), FileTrust::Signed);
        assert!(matches!(
            signature("/bin/ls"),
            Signature::Signed {
                signer: Some(_),
                ..
            }
        ));
        let f = std::env::temp_dir().join(format!("rustmtm-unsigned-{}", std::process::id()));
        std::fs::write(&f, "#!/bin/sh\n").unwrap();
        assert_eq!(file_trust(&f.to_string_lossy()), FileTrust::Unsigned);
        std::fs::remove_file(f).unwrap();
        assert_eq!(file_trust("-x"), FileTrust::Unknown);
    }
}
