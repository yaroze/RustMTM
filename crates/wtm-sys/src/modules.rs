//! The modules (DLLs) a process has loaded, and who signed a file. The
//! signature check works offline (no revocation lookups) and accepts catalog
//! signatures, which is how most of Windows' own files are signed.

use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::{
    CERT_E_REVOKED, CERT_E_UNTRUSTEDCA, CERT_E_UNTRUSTEDROOT, CERT_E_UNTRUSTEDTESTROOT,
    ERROR_BAD_LENGTH, HANDLE, HWND, TRUST_E_BAD_DIGEST, TRUST_E_EXPLICIT_DISTRUST,
    TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_SHA1_ALGORITHM, BCRYPT_SHA256_ALGORITHM, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    CERT_NAME_STR_REVERSE_FLAG, CERT_STRING_TYPE, CERT_X500_NAME_STR, CertGetNameStringW,
    CertNameToStrW, X509_ASN_ENCODING,
};
use windows::Win32::Security::WinTrust::{
    DRIVER_ACTION_VERIFY, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA,
    WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG,
    WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows::core::{HRESULT, PCWSTR};

use crate::handle::OwnedHandle;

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

/// How often a module snapshot is retried when the target's loader list is
/// changing underneath it (`ERROR_BAD_LENGTH`).
const SNAPSHOT_ATTEMPTS: usize = 8;

/// Modules mapped into `pid`, started at `create_time` (0: not checked),
/// the executable first. Reads the process's loader data, so only on
/// request. A handle held meanwhile keeps the PID from going to another
/// process; one that started at another time is refused.
pub fn process_modules(pid: u32, create_time: i64) -> crate::Result<Vec<Module>> {
    use crate::control::{Access, ProcessHandle};
    let held = if create_time == 0 {
        None
    } else {
        let handle = ProcessHandle::open(pid, Access::QUERY)?;
        if handle.create_time()? != create_time {
            return Err(crate::Error::Reused { pid });
        }
        Some(handle)
    };
    let snapshot = module_snapshot(pid)?;
    drop(held);
    let mut entry = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut modules = Vec::new();
    // SAFETY: the snapshot handle is open and `entry` has its size filled in.
    let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut entry) }.is_ok();
    while more {
        modules.push(Module {
            name: from_wide(&entry.szModule),
            path: from_wide(&entry.szExePath),
            size: u64::from(entry.modBaseSize),
            base: entry.modBaseAddr as usize as u64,
        });
        // SAFETY: as above; `entry` keeps its size across calls.
        more = unsafe { Module32NextW(snapshot.raw(), &mut entry) }.is_ok();
    }
    Ok(modules)
}

/// A module snapshot of `pid`, covering both 64- and 32-bit modules.
fn module_snapshot(pid: u32) -> crate::Result<OwnedHandle> {
    let mut attempt = 0;
    loop {
        // SAFETY: plain call; the returned handle is owned by the wrapper.
        match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) } {
            Ok(handle) => return Ok(OwnedHandle::new(handle)),
            Err(e)
                if e.code() == ERROR_BAD_LENGTH.to_hresult() && attempt + 1 < SNAPSHOT_ATTEMPTS =>
            {
                attempt += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// The text before the first NUL of a fixed UTF-16 buffer.
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    crate::utf16_lossy(&buf[..end])
}

/// `s` as a NUL-terminated UTF-16 string.
fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Who signed the file at `path`, offline.
pub fn signature(path: &str) -> Signature {
    let wide = to_wide(path);
    match verify_embedded(&wide) {
        Verdict::Trusted(signer) => Signature::Signed {
            signer,
            catalog: false,
        },
        Verdict::Failed(code) => Signature::Invalid(describe(code)),
        Verdict::NoSignature => match verify_catalog(path, &wide) {
            Some(Verdict::Trusted(signer)) => Signature::Signed {
                signer,
                catalog: true,
            },
            Some(Verdict::Failed(code)) => Signature::Invalid(describe(code)),
            Some(Verdict::NoSignature) | None => Signature::Unsigned,
        },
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
/// from a bad signature. The programs of an app package are often
/// [`FileTrust::Unsigned`]: Windows checks them against the package.
pub fn file_trust(path: &str) -> FileTrust {
    if File::open(path).is_err() {
        return FileTrust::Unknown;
    }
    let wide = to_wide(path);
    let embedded = verify_embedded(&wide);
    let catalog = match embedded {
        Verdict::NoSignature => verify_catalog(path, &wide),
        _ => None,
    };
    trust_of(&embedded, catalog.as_ref())
}

fn trust_of(embedded: &Verdict, catalog: Option<&Verdict>) -> FileTrust {
    match (embedded, catalog) {
        (Verdict::Trusted(_), _) | (_, Some(Verdict::Trusted(_))) => FileTrust::Signed,
        (Verdict::Failed(code), _) if *code == TRUST_E_BAD_DIGEST => FileTrust::Altered,
        (Verdict::Failed(code), _) | (_, Some(Verdict::Failed(code)))
            if [
                CERT_E_UNTRUSTEDROOT,
                CERT_E_UNTRUSTEDTESTROOT,
                CERT_E_UNTRUSTEDCA,
                CERT_E_REVOKED,
                TRUST_E_EXPLICIT_DISTRUST,
            ]
            .contains(code) =>
        {
            FileTrust::Untrusted
        }
        (Verdict::NoSignature, Some(Verdict::NoSignature)) => FileTrust::Unsigned,
        _ => FileTrust::Unknown,
    }
}

/// Whether the file at `path` was installed by the app package
/// `full_name`, and the package came signed. Windows then checks the file
/// against the package, which only it can write to.
///
/// A package's name alone says less: a package may run programs from a
/// folder outside it, and in developer mode an unsigned one can be
/// registered from any folder.
pub fn in_signed_package(full_name: &str, path: &str) -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Storage::Packaging::Appx::{
        GetPackagePathByFullName, GetStagedPackageOrigin, PackageOrigin,
    };
    // Before the path is resolved: a network drive can stall for long.
    if !crate::volumes::stays_on_fixed_drives(path) {
        return false;
    }
    let name = to_wide(full_name);
    let mut origin = PackageOrigin::default();
    // SAFETY: `name` ends in NUL; `origin` is valid for the call.
    let known = unsafe { GetStagedPackageOrigin(PCWSTR(name.as_ptr()), &mut origin) };
    if known != ERROR_SUCCESS || !signed_origin(origin) {
        return false;
    }
    let mut folder = [0u16; 1024];
    let mut len = folder.len() as u32;
    // SAFETY: `name` ends in NUL; `folder` is writable for `len` characters.
    let found = unsafe {
        GetPackagePathByFullName(
            PCWSTR(name.as_ptr()),
            &mut len,
            Some(windows::core::PWSTR(folder.as_mut_ptr())),
        )
    };
    // Resolved, since an app moved to another drive is reached by a link.
    let resolved = |p: &str| std::fs::canonicalize(p).ok();
    found == ERROR_SUCCESS
        && match (resolved(&from_wide(&folder)), resolved(path)) {
            (Some(folder), Some(file)) => file.starts_with(folder),
            _ => false,
        }
}

fn signed_origin(origin: windows::Win32::Storage::Packaging::Appx::PackageOrigin) -> bool {
    use windows::Win32::Storage::Packaging::Appx::{
        PackageOrigin_DeveloperSigned, PackageOrigin_Inbox, PackageOrigin_LineOfBusiness,
        PackageOrigin_Store,
    };
    [
        PackageOrigin_Inbox,
        PackageOrigin_Store,
        PackageOrigin_DeveloperSigned,
        PackageOrigin_LineOfBusiness,
    ]
    .contains(&origin)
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

/// The signer of the embedded Authenticode signature of the file at
/// `path`, offline. `Ok(None)`: no embedded signature; `Err`: one that does
/// not hold, or whose signer cannot be read.
pub fn embedded_signer(path: &str) -> Result<Option<Signer>, String> {
    let wide = to_wide(path);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = trust_data(WINTRUST_DATA_0 { pFile: &mut file }, false);
    let (status, signer) = trust_reading(&mut data, signer_of);
    if status.is_ok() {
        signer
            .map(Some)
            .ok_or_else(|| "the signer cannot be read".to_owned())
    } else if is_missing_signature(status) {
        Ok(None)
    } else {
        Err(describe(status))
    }
}

/// What one WinVerifyTrust call concluded.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Trusted(Option<String>),
    NoSignature,
    Failed(HRESULT),
}

impl Verdict {
    fn from_status(status: HRESULT, signer: impl FnOnce() -> Option<String>) -> Self {
        if status.is_ok() {
            Verdict::Trusted(signer())
        } else if is_missing_signature(status) {
            Verdict::NoSignature
        } else {
            Verdict::Failed(status)
        }
    }
}

/// Statuses that mean "no signature to check" rather than "a bad one".
fn is_missing_signature(status: HRESULT) -> bool {
    status == TRUST_E_NOSIGNATURE
        || status == TRUST_E_SUBJECT_FORM_UNKNOWN
        || status == TRUST_E_PROVIDER_UNKNOWN
}

fn describe(code: HRESULT) -> String {
    let text = code.message();
    let text = text.trim();
    if text.is_empty() {
        format!("error {:#010x}", code.0 as u32)
    } else {
        text.to_owned()
    }
}

/// A WINTRUST_DATA set up for an offline, silent check that keeps its state
/// so the signer can be read afterwards.
fn trust_data(choice: WINTRUST_DATA_0, catalog: bool) -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: if catalog {
            WTD_CHOICE_CATALOG
        } else {
            WTD_CHOICE_FILE
        },
        Anonymous: choice,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    }
}

/// Runs the generic Authenticode policy over `data`, reads the signer while
/// the state is open, then releases the state.
fn run_trust(data: &mut WINTRUST_DATA) -> Verdict {
    let (status, signer) = trust_reading(data, signer_name);
    Verdict::from_status(status, || signer)
}

/// Runs the generic Authenticode policy over `data`, `read`s the open
/// state, then releases it.
fn trust_reading<T>(data: &mut WINTRUST_DATA, read: impl FnOnce(HANDLE) -> T) -> (HRESULT, T) {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and everything its union points at outlive the call.
    let status = HRESULT(unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action,
            (data as *mut WINTRUST_DATA).cast(),
        )
    });
    let read = read(data.hWVTStateData);
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: closing the state the verify call opened; same inputs.
    unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action,
            (data as *mut WINTRUST_DATA).cast(),
        );
    }
    (status, read)
}

fn verify_embedded(wide: &[u16]) -> Verdict {
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = trust_data(WINTRUST_DATA_0 { pFile: &mut file }, false);
    run_trust(&mut data)
}

/// A catalog admin context, released on drop.
struct CatAdmin(isize);

impl Drop for CatAdmin {
    fn drop(&mut self) {
        // SAFETY: the context came from CryptCATAdminAcquireContext2.
        let _ = unsafe { CryptCATAdminReleaseContext(self.0, 0) };
    }
}

/// A catalog found for a hash; released before its admin context.
struct CatInfo<'a> {
    admin: &'a CatAdmin,
    raw: isize,
}

impl Drop for CatInfo<'_> {
    fn drop(&mut self) {
        // SAFETY: `raw` came from CryptCATAdminEnumCatalogFromHash on `admin`.
        let _ = unsafe { CryptCATAdminReleaseCatalogContext(self.admin.0, self.raw, 0) };
    }
}

/// Looks the file's hash up in the system catalogs, trying SHA-256 first and
/// then SHA-1 for older catalogs. `None` when the file cannot be read.
fn verify_catalog(path: &str, wide: &[u16]) -> Option<Verdict> {
    let file = File::open(path).ok()?;
    let handle = HANDLE(file.as_raw_handle());
    let mut last = Verdict::NoSignature;
    for algorithm in [BCRYPT_SHA256_ALGORITHM, BCRYPT_SHA1_ALGORITHM] {
        match verify_catalog_with(algorithm, handle, wide) {
            Some(v @ Verdict::Trusted(_)) => return Some(v),
            Some(v) => last = v,
            None => {}
        }
    }
    Some(last)
}

fn verify_catalog_with(algorithm: PCWSTR, file: HANDLE, wide: &[u16]) -> Option<Verdict> {
    let mut raw = 0isize;
    // SAFETY: out-pointer is valid; the subsystem GUID and algorithm name are
    // static.
    unsafe {
        CryptCATAdminAcquireContext2(&mut raw, Some(&DRIVER_ACTION_VERIFY), algorithm, None, None)
    }
    .ok()?;
    let admin = CatAdmin(raw);

    let mut hash = file_hash(&admin, file)?;
    // SAFETY: the admin context is live and `hash` is the file's digest.
    let found = unsafe { CryptCATAdminEnumCatalogFromHash(admin.0, &hash, None, None) };
    if found == 0 {
        return None;
    }
    let info = CatInfo {
        admin: &admin,
        raw: found,
    };
    let mut catalog = CATALOG_INFO {
        cbStruct: size_of::<CATALOG_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info.raw` is a live catalog context; `catalog` is sized.
    unsafe { CryptCATCatalogInfoFromContext(info.raw, &mut catalog, 0) }.ok()?;

    let tag = to_wide(&hex_upper(&hash));
    let mut member = WINTRUST_CATALOG_INFO {
        cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
        pcwszCatalogFilePath: PCWSTR(catalog.wszCatalogFile.as_ptr()),
        pcwszMemberTag: PCWSTR(tag.as_ptr()),
        pcwszMemberFilePath: PCWSTR(wide.as_ptr()),
        hMemberFile: file,
        pbCalculatedFileHash: hash.as_mut_ptr(),
        cbCalculatedFileHash: hash.len() as u32,
        hCatAdmin: admin.0,
        ..Default::default()
    };
    let mut data = trust_data(
        WINTRUST_DATA_0 {
            pCatalog: &mut member,
        },
        true,
    );
    let verdict = run_trust(&mut data);
    drop(info);
    Some(verdict)
}

/// The file's digest under the admin context's hash algorithm.
fn file_hash(admin: &CatAdmin, file: HANDLE) -> Option<Vec<u8>> {
    let mut len = 0u32;
    // SAFETY: a size query; no buffer is written.
    unsafe { CryptCATAdminCalcHashFromFileHandle2(admin.0, file, &mut len, None, None) }.ok()?;
    if len == 0 {
        return None;
    }
    let mut hash = vec![0u8; len as usize];
    // SAFETY: `hash` holds `len` bytes, as the size query asked for.
    unsafe {
        CryptCATAdminCalcHashFromFileHandle2(admin.0, file, &mut len, Some(hash.as_mut_ptr()), None)
    }
    .ok()?;
    hash.truncate(len as usize);
    Some(hash)
}

fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02X}");
        out
    })
}

/// The leaf certificate of the first signer in an open WinVerifyTrust state.
///
/// # Safety
/// `state` must be open; the certificate lives until it is closed.
unsafe fn leaf_certificate(state: HANDLE) -> Option<*const CERT_CONTEXT> {
    if state.is_invalid() {
        return None;
    }
    // SAFETY: every pointer read is checked for null and lives as long as
    // the open state.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return None;
        }
        let cert = (*(*signer).pasCertChain).pCert;
        (!cert.is_null()).then_some(cert)
    }
}

/// The display name and X.500 subject of the first signer's certificate.
fn signer_of(state: HANDLE) -> Option<Signer> {
    let name = signer_name(state)?;
    // SAFETY: the state is open while WinVerifyTrust's reader runs; the
    // certificate and its info outlive these calls.
    unsafe {
        let cert = leaf_certificate(state)?;
        let info = (*cert).pCertInfo;
        if info.is_null() {
            return None;
        }
        let subject = &(*info).Subject;
        let kind = CERT_STRING_TYPE(CERT_X500_NAME_STR.0 | CERT_NAME_STR_REVERSE_FLAG);
        let len = CertNameToStrW(X509_ASN_ENCODING, subject, kind, None);
        if len <= 1 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        CertNameToStrW(X509_ASN_ENCODING, subject, kind, Some(&mut buf));
        let subject = from_wide(&buf);
        (!subject.is_empty()).then_some(Signer { name, subject })
    }
}

/// The display name on the leaf certificate of the first signer.
fn signer_name(state: HANDLE) -> Option<String> {
    // SAFETY: `state` is the open WinVerifyTrust state; the certificate
    // lives until it is closed.
    unsafe {
        let cert = leaf_certificate(state)?;
        let len = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None);
        if len <= 1 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
        let name = from_wide(&buf);
        (!name.is_empty()).then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system32(file: &str) -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32\{file}")
    }

    #[test]
    fn wide_round_trip_stops_at_nul() {
        let wide = to_wide("ab");
        assert_eq!(wide, [b'a' as u16, b'b' as u16, 0]);
        assert_eq!(from_wide(&[b'x' as u16, 0, b'y' as u16]), "x");
        assert_eq!(from_wide(&[b'z' as u16; 3]), "zzz");
    }

    #[test]
    fn member_tag_is_upper_hex() {
        assert_eq!(hex_upper(&[0x00, 0xab, 0x7f]), "00AB7F");
        assert_eq!(hex_upper(&[]), "");
    }

    #[test]
    fn only_certain_verdicts_are_called_unsigned_or_altered() {
        let bad = Verdict::Failed(TRUST_E_BAD_DIGEST);
        // CERT_E_CHAINING: an intermediate certificate is not on this Mac.
        let chain = Verdict::Failed(HRESULT(0x800B_010A_u32 as i32));
        let none = Verdict::NoSignature;
        let good = Verdict::Trusted(None);
        assert_eq!(trust_of(&good, None), FileTrust::Signed);
        assert_eq!(trust_of(&none, Some(&good)), FileTrust::Signed);
        assert_eq!(trust_of(&none, Some(&none)), FileTrust::Unsigned);
        assert_eq!(trust_of(&none, None), FileTrust::Unknown);
        assert_eq!(trust_of(&none, Some(&chain)), FileTrust::Unknown);
        assert_eq!(trust_of(&bad, None), FileTrust::Altered);
        assert_eq!(trust_of(&chain, None), FileTrust::Unknown);
        for code in [
            CERT_E_UNTRUSTEDROOT,
            CERT_E_UNTRUSTEDTESTROOT,
            CERT_E_UNTRUSTEDCA,
            CERT_E_REVOKED,
            TRUST_E_EXPLICIT_DISTRUST,
        ] {
            let distrusted = Verdict::Failed(code);
            assert_eq!(trust_of(&distrusted, None), FileTrust::Untrusted);
            assert_eq!(trust_of(&none, Some(&distrusted)), FileTrust::Untrusted);
        }
    }

    #[test]
    fn only_packages_that_came_signed_vouch_for_their_files() {
        use windows::Win32::Storage::Packaging::Appx::PackageOrigin;
        // Unknown, unsigned, inbox, store, developer unsigned, developer
        // signed, line of business.
        let signed: Vec<_> = (0..7).map(|n| signed_origin(PackageOrigin(n))).collect();
        assert_eq!(signed, [false, false, true, true, false, true, true]);
        let me = std::env::current_exe().unwrap();
        assert!(!in_signed_package(
            "No.Such.Package_1.0.0.0_x64__abc",
            &me.to_string_lossy()
        ));
    }

    #[test]
    fn real_files_are_told_apart() {
        assert_eq!(file_trust(&system32("kernel32.dll")), FileTrust::Signed);
        // This test program is built here and signed by nobody.
        let me = std::env::current_exe().unwrap();
        assert_eq!(file_trust(&me.to_string_lossy()), FileTrust::Unsigned);
        assert_eq!(file_trust(r"C:\no\such\file.exe"), FileTrust::Unknown);
    }

    #[test]
    fn missing_signature_is_not_a_failure() {
        assert_eq!(
            Verdict::from_status(TRUST_E_NOSIGNATURE, || None),
            Verdict::NoSignature
        );
        assert_eq!(
            Verdict::from_status(HRESULT(0), || Some("Me".into())),
            Verdict::Trusted(Some("Me".into()))
        );
        let bad = HRESULT(0x8009_6010_u32 as i32); // TRUST_E_BAD_DIGEST
        assert_eq!(Verdict::from_status(bad, || None), Verdict::Failed(bad));
        assert!(!describe(bad).is_empty());
    }

    #[test]
    fn own_process_lists_its_executable_first() {
        let me = std::process::id();
        let started = crate::control::ProcessHandle::open(me, crate::control::Access::QUERY)
            .unwrap()
            .create_time()
            .unwrap();
        assert!(matches!(
            process_modules(me, started + 1),
            Err(crate::Error::Reused { .. })
        ));
        let modules = process_modules(me, started).unwrap();
        assert!(modules.len() > 1);
        let exe = std::env::current_exe().unwrap();
        assert!(modules[0].path.eq_ignore_ascii_case(&exe.to_string_lossy()));
        assert!(modules.iter().all(|m| m.size > 0 && !m.name.is_empty()));
        assert!(
            modules
                .iter()
                .any(|m| m.name.eq_ignore_ascii_case("ntdll.dll"))
        );
    }

    #[test]
    fn windows_files_are_signed() {
        // Whether embedded or through a catalog, both carry Microsoft's name.
        for file in ["kernel32.dll", "notepad.exe"] {
            let path = system32(file);
            if !std::path::Path::new(&path).exists() {
                continue;
            }
            match signature(&path) {
                Signature::Signed { signer, .. } => {
                    assert!(signer.is_some_and(|s| s.contains("Microsoft")), "{file}");
                }
                other => panic!("{file}: {other:?}"),
            }
        }
    }

    #[test]
    fn catalog_signed_windows_files() {
        // ARP.EXE carries no signature of its own; Windows signs it through
        // a catalog.
        let path = system32("ARP.EXE");
        if !std::path::Path::new(&path).exists() {
            return;
        }
        match signature(&path) {
            Signature::Signed { signer, catalog } => {
                assert!(catalog);
                assert!(signer.is_some_and(|s| s.contains("Microsoft")));
            }
            other => panic!("ARP.EXE: {other:?}"),
        }
    }

    #[test]
    fn unsigned_and_missing_files() {
        let dir = std::env::temp_dir().join(format!("wtm-sig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("plain.txt");
        std::fs::write(&plain, b"not signed").unwrap();
        assert_eq!(signature(&plain.to_string_lossy()), Signature::Unsigned);
        assert!(!matches!(
            signature(&dir.join("absent.dll").to_string_lossy()),
            Signature::Signed { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
