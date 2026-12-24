//! The parts of libproc, sysctl, IOKit, Core Foundation and Core Graphics
//! that the macOS modules share, behind safe functions.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::{MaybeUninit, size_of};
use std::ptr::null_mut;

use crate::{Error, Result};

/// 100 ns intervals between 1601-01-01 and 1970-01-01.
pub(crate) const FILETIME_UNIX_OFFSET: i64 = 116_444_736_000_000_000;

// ---------------------------------------------------------------- sysctl

/// The bytes of the sysctl `mib`. Lists such as the process table can grow
/// between asking for the size and the read, so there is slack and a retry.
pub(crate) fn sysctl_bytes(call: &'static str, mib: &[c_int]) -> Result<Vec<u8>> {
    let mut mib = mib.to_vec();
    for _ in 0..4 {
        let mut len = 0usize;
        // SAFETY: a null buffer asks for the size only; `mib` has the length given.
        let r = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                null_mut(),
                &mut len,
                null_mut(),
                0,
            )
        };
        if r != 0 {
            return Err(Error::last(call));
        }
        len += len / 8 + 1024;
        let mut buf = vec![0u8; len];
        // SAFETY: `buf` has room for `len` bytes.
        let r = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                buf.as_mut_ptr().cast(),
                &mut len,
                null_mut(),
                0,
            )
        };
        if r == 0 {
            buf.truncate(len);
            return Ok(buf);
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOMEM) {
            return Err(Error::last(call));
        }
    }
    Err(Error::errno(call, libc::ENOMEM))
}

/// The bytes of a sysctl by name.
pub(crate) fn sysctl_named(name: &str) -> Option<Vec<u8>> {
    let name = CString::new(name).ok()?;
    for _ in 0..4 {
        let mut len = 0usize;
        // SAFETY: a null buffer asks for the size only.
        let r = unsafe { libc::sysctlbyname(name.as_ptr(), null_mut(), &mut len, null_mut(), 0) };
        if r != 0 {
            return None;
        }
        len += len / 8 + 16;
        let mut buf = vec![0u8; len];
        // SAFETY: `buf` has room for `len` bytes.
        let r = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                null_mut(),
                0,
            )
        };
        if r == 0 {
            buf.truncate(len);
            return Some(buf);
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOMEM) {
            return None;
        }
    }
    None
}

pub(crate) fn sysctl_u64(name: &str) -> Option<u64> {
    let b = sysctl_named(name)?;
    match b.len() {
        4 => Some(u64::from(u32::from_ne_bytes(b[..4].try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(b[..8].try_into().ok()?)),
        _ => None,
    }
}

pub(crate) fn sysctl_text(name: &str) -> Option<String> {
    let b = sysctl_named(name)?;
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    let s = String::from_utf8_lossy(&b[..end]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// A little-endian field of a kernel record; every Mac is little-endian.
pub(crate) fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

/// The text before the first NUL of a fixed C buffer.
pub(crate) fn text(buf: &[u8]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Reinterprets a fixed `c_char` buffer as text.
pub(crate) fn chars(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().map(|c| *c as u8).collect();
    text(&bytes)
}

// ---------------------------------------------------------------- time

/// (numerator, denominator) from Mach absolute time to nanoseconds.
fn timebase() -> (u64, u64) {
    use std::sync::OnceLock;
    static BASE: OnceLock<(u64, u64)> = OnceLock::new();
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Info) -> c_int;
    }
    *BASE.get_or_init(|| {
        let mut info = Info::default();
        // SAFETY: fills the structure given.
        let r = unsafe { mach_timebase_info(&mut info) };
        if r == 0 && info.denom != 0 {
            (u64::from(info.numer), u64::from(info.denom))
        } else {
            (1, 1)
        }
    })
}

/// Mach absolute time units as 100 ns units.
pub(crate) fn mach_to_100ns(t: u64) -> u64 {
    let (numer, denom) = timebase();
    (u128::from(t) * u128::from(numer) / u128::from(denom) / 100) as u64
}

// ---------------------------------------------------------------- libproc

/// Plain-old-data the kernel fills in: every bit pattern is a valid value.
///
/// # Safety
/// Implement only for `repr(C)` types of integers and arrays of them.
pub(crate) unsafe trait Pod: Copy {}
// SAFETY: C structures of integers.
unsafe impl Pod for libc::proc_taskallinfo {}
// SAFETY: as above.
unsafe impl Pod for libc::proc_vnodepathinfo {}
// SAFETY: as above.
unsafe impl Pod for libc::proc_threadinfo {}
// SAFETY: as above.
unsafe impl Pod for libc::proc_fdinfo {}
// SAFETY: as above.
unsafe impl Pod for u64 {}

/// One fixed-size `proc_pidinfo` answer.
pub(crate) fn pid_info<T: Pod>(pid: u32, flavor: c_int, arg: u64) -> Result<T> {
    let mut out = MaybeUninit::<T>::zeroed();
    let size = size_of::<T>() as c_int;
    // SAFETY: `out` has room for `size` bytes.
    let n = unsafe { libc::proc_pidinfo(pid as c_int, flavor, arg, out.as_mut_ptr().cast(), size) };
    if n == size {
        // SAFETY: completely written, and `T` accepts any bits.
        Ok(unsafe { out.assume_init() })
    } else if n > 0 {
        Err(Error::errno("proc_pidinfo", libc::EINVAL))
    } else {
        Err(Error::last("proc_pidinfo"))
    }
}

/// A `proc_pidinfo` answer read as raw bytes, for structures libc lacks.
pub(crate) fn pid_info_bytes(pid: u32, flavor: c_int, arg: u64, size: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; size];
    // SAFETY: `out` has room for `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as c_int,
            flavor,
            arg,
            out.as_mut_ptr().cast(),
            size as c_int,
        )
    };
    if n <= 0 {
        return Err(Error::last("proc_pidinfo"));
    }
    out.truncate(n as usize);
    Ok(out)
}

/// A `proc_pidinfo` answer that is a list, with room for `expected` entries
/// to start with; `most` bounds it.
pub(crate) fn pid_list<T: Pod>(
    pid: u32,
    flavor: c_int,
    expected: usize,
    most: usize,
) -> Result<Vec<T>> {
    let mut room = expected.clamp(16, most);
    loop {
        let mut out: Vec<T> = Vec::with_capacity(room);
        let bytes = (room * size_of::<T>()) as c_int;
        // SAFETY: `out` has room for `bytes` bytes.
        let n =
            unsafe { libc::proc_pidinfo(pid as c_int, flavor, 0, out.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return Err(Error::last("proc_pidinfo"));
        }
        if n < bytes || room >= most {
            // SAFETY: the kernel wrote `n` bytes of whole entries.
            unsafe { out.set_len(n as usize / size_of::<T>()) };
            return Ok(out);
        }
        room = (room * 2).min(most);
    }
}

/// A `proc_pidfdinfo` answer as raw bytes.
pub(crate) fn fd_info_bytes(pid: u32, fd: i32, flavor: c_int, size: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; size];
    // SAFETY: `out` has room for `size` bytes.
    let n = unsafe {
        libc::proc_pidfdinfo(
            pid as c_int,
            fd,
            flavor,
            out.as_mut_ptr().cast(),
            size as c_int,
        )
    };
    (n as usize == size).then_some(out)
}

pub(crate) fn rusage(pid: u32) -> Option<libc::rusage_info_v4> {
    let mut out = MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer matches the flavor asked for.
    let r = unsafe {
        libc::proc_pid_rusage(pid as c_int, libc::RUSAGE_INFO_V4, out.as_mut_ptr().cast())
    };
    // SAFETY: integers only, written by the kernel.
    (r == 0).then(|| unsafe { out.assume_init() })
}

pub(crate) fn pid_path(pid: u32) -> Result<String> {
    let mut buf = [0u8; 4 * 1024];
    // SAFETY: `buf` has room for the size given.
    let n = unsafe { libc::proc_pidpath(pid as c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return Err(Error::last("proc_pidpath"));
    }
    Ok(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

// ---------------------------------------------------------------- Core Foundation

pub(crate) type CFTypeRef = *const c_void;
type CFIndex = isize;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: u8,
    ) -> CFTypeRef;
    fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(len: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: CFIndex, encoding: u32) -> u8;
    fn CFNumberGetValue(n: CFTypeRef, kind: CFIndex, out: *mut c_void) -> u8;
    fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFArrayGetCount(a: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: CFIndex) -> CFTypeRef;
    fn CFLocaleCopyPreferredLanguages() -> CFTypeRef;
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: CFIndex) -> CFTypeRef;
    fn CFPropertyListCreateWithData(
        alloc: CFTypeRef,
        data: CFTypeRef,
        options: u64,
        format: *mut CFIndex,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
    fn CFPreferencesCopyAppValue(key: CFTypeRef, application: CFTypeRef) -> CFTypeRef;
    static kCFPreferencesAnyApplication: CFTypeRef;
    fn CFURLCreateFromFileSystemRepresentation(
        alloc: CFTypeRef,
        path: *const u8,
        len: CFIndex,
        directory: u8,
    ) -> CFTypeRef;
    fn CFBundleCreate(alloc: CFTypeRef, url: CFTypeRef) -> CFTypeRef;
    fn CFBundleGetValueForInfoDictionaryKey(bundle: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
}

const UTF8: u32 = 0x0800_0100;
const NUMBER_SINT64: CFIndex = 4;
const NUMBER_FLOAT64: CFIndex = 6;

/// An owned (retained) Core Foundation object.
#[derive(Debug)]
pub(crate) struct Cf(CFTypeRef);

impl Cf {
    /// Takes over an object returned by a Create or Copy function.
    ///
    /// # Safety
    /// `raw` is null or an object the caller owns one reference to.
    pub(crate) unsafe fn owned(raw: CFTypeRef) -> Option<Self> {
        // Not `then_some`: it would make, and then release, a null object.
        (!raw.is_null()).then(|| Self(raw))
    }

    /// # Safety
    /// `raw` is null or a live object.
    unsafe fn borrowed(raw: CFTypeRef) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: a live object; the reference is given back on drop.
        Some(Self(unsafe { CFRetain(raw) }))
    }

    pub(crate) fn raw(&self) -> CFTypeRef {
        self.0
    }

    pub(crate) fn string(s: &str) -> Self {
        // SAFETY: the bytes are valid UTF-8 of the length given.
        let raw = unsafe {
            CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as CFIndex, UTF8, 0)
        };
        assert!(!raw.is_null(), "UTF-8 text always makes a string");
        Self(raw)
    }

    fn is(&self, id: usize) -> bool {
        // SAFETY: a live object.
        unsafe { CFGetTypeID(self.0) == id }
    }

    pub(crate) fn text(&self) -> Option<String> {
        // SAFETY: checked to be a string before it is used as one; the
        // buffer has the size given.
        unsafe {
            if !self.is(CFStringGetTypeID()) {
                return None;
            }
            let size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(self.0), UTF8) + 1;
            let mut buf = vec![0u8; size as usize];
            (CFStringGetCString(self.0, buf.as_mut_ptr().cast(), size, UTF8) != 0)
                .then(|| text(&buf))
        }
    }

    pub(crate) fn int(&self) -> Option<i64> {
        let mut v = 0i64;
        // SAFETY: checked to be a number; `v` matches the type asked for.
        unsafe {
            (self.is(CFNumberGetTypeID())
                && CFNumberGetValue(self.0, NUMBER_SINT64, (&raw mut v).cast()) != 0)
                .then_some(v)
        }
    }

    pub(crate) fn float(&self) -> Option<f64> {
        let mut v = 0f64;
        // SAFETY: checked to be a number; `v` matches the type asked for.
        unsafe {
            (self.is(CFNumberGetTypeID())
                && CFNumberGetValue(self.0, NUMBER_FLOAT64, (&raw mut v).cast()) != 0)
                .then_some(v)
        }
    }

    pub(crate) fn bool(&self) -> Option<bool> {
        // SAFETY: checked to be a boolean.
        unsafe {
            self.is(CFBooleanGetTypeID())
                .then(|| CFBooleanGetValue(self.0) != 0)
        }
    }

    /// The value of `key` in a dictionary.
    pub(crate) fn get(&self, key: &str) -> Option<Self> {
        // SAFETY: checked to be a dictionary; the value lives as long as it
        // and is retained.
        unsafe {
            if !self.is(CFDictionaryGetTypeID()) {
                return None;
            }
            Self::borrowed(CFDictionaryGetValue(self.0, Self::string(key).0))
        }
    }

    /// The items of an array; empty for anything else.
    pub(crate) fn items(&self) -> Vec<Self> {
        // SAFETY: checked to be an array; indices stay below its count.
        unsafe {
            if !self.is(CFArrayGetTypeID()) {
                return Vec::new();
            }
            (0..CFArrayGetCount(self.0))
                .filter_map(|i| Self::borrowed(CFArrayGetValueAtIndex(self.0, i)))
                .collect()
        }
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference.
        unsafe { CFRelease(self.0) }
    }
}

pub(crate) fn preferred_language() -> Option<String> {
    // SAFETY: a Copy function without arguments.
    let list = unsafe { Cf::owned(CFLocaleCopyPreferredLanguages()) }?;
    list.items().first()?.text()
}

/// A property list, binary or XML.
pub(crate) fn property_list(bytes: &[u8]) -> Option<Cf> {
    // SAFETY: the bytes have the length given; both are Create functions,
    // and format and error may be left out.
    unsafe {
        let data = Cf::owned(CFDataCreate(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as CFIndex,
        ))?;
        Cf::owned(CFPropertyListCreateWithData(
            std::ptr::null(),
            data.raw(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ))
    }
}

/// A number in the account's settings for all programs.
pub(crate) fn global_preference(key: &str) -> Option<i64> {
    // SAFETY: a Copy function with live strings.
    let value = unsafe {
        Cf::owned(CFPreferencesCopyAppValue(
            Cf::string(key).raw(),
            kCFPreferencesAnyApplication,
        ))
    }?;
    // `defaults write` without a type stores text.
    value.int().or_else(|| value.text()?.parse().ok())
}

/// An app's folder, for its property list.
pub(crate) struct Bundle(Cf);

impl Bundle {
    pub(crate) fn open(path: &str) -> Option<Self> {
        // SAFETY: the path has the length given; both are Create functions.
        unsafe {
            let url = Cf::owned(CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                path.as_ptr(),
                path.len() as CFIndex,
                1,
            ))?;
            Cf::owned(CFBundleCreate(std::ptr::null(), url.raw())).map(Self)
        }
    }

    pub(crate) fn info(&self, key: &str) -> Option<String> {
        // SAFETY: a live bundle; its value is retained at once.
        unsafe {
            Cf::borrowed(CFBundleGetValueForInfoDictionaryKey(
                self.0.raw(),
                Cf::string(key).raw(),
            ))
        }?
        .text()
    }
}

// ---------------------------------------------------------------- Security

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecStaticCodeCreateWithPath(path: CFTypeRef, flags: u32, code: *mut CFTypeRef) -> i32;
    fn SecCodeCopySigningInformation(code: CFTypeRef, flags: u32, info: *mut CFTypeRef) -> i32;
    fn SecCertificateCopySubjectSummary(certificate: CFTypeRef) -> CFTypeRef;
}

/// The name in the certificate a program says it was signed with. Only
/// read, not checked: `modules::file_trust` does that, slowly.
pub(crate) fn claimed_signer(path: &str) -> Option<String> {
    /// `kSecCSSigningInformation`: the certificates too.
    const SIGNING: u32 = 1 << 1;
    // SAFETY: the path has the length given; the Create and Copy functions
    // hand over one reference each, and only on success. The first entry of
    // "certificates" is the one that signed, always a certificate.
    unsafe {
        let url = Cf::owned(CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path.as_ptr(),
            path.len() as CFIndex,
            0,
        ))?;
        let mut code = std::ptr::null();
        if SecStaticCodeCreateWithPath(url.raw(), 0, &mut code) != 0 {
            return None;
        }
        let code = Cf::owned(code)?;
        let mut info = std::ptr::null();
        if SecCodeCopySigningInformation(code.raw(), SIGNING, &mut info) != 0 {
            return None;
        }
        let certificates = Cf::owned(info)?.get("certificates")?.items();
        Cf::owned(SecCertificateCopySubjectSummary(
            certificates.first()?.raw(),
        ))?
        .text()
    }
}

// ---------------------------------------------------------------- IOKit

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
    fn IOServiceGetMatchingServices(port: u32, matching: CFTypeRef, out: *mut u32) -> c_int;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CFTypeRef,
        alloc: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
    fn IORegistryEntrySearchCFProperty(
        entry: u32,
        plane: *const c_char,
        key: CFTypeRef,
        alloc: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
    fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, out: *mut u32) -> c_int;
    fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, out: *mut u32) -> c_int;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, out: *mut u64) -> c_int;
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(info: CFTypeRef) -> CFTypeRef;
    fn IOPSGetPowerSourceDescription(info: CFTypeRef, source: CFTypeRef) -> CFTypeRef;
    fn IOPMAssertionCreateWithName(
        kind: CFTypeRef,
        level: u32,
        name: CFTypeRef,
        out: *mut u32,
    ) -> c_int;
    fn IOPMAssertionRelease(id: u32) -> c_int;
}

const SERVICE_PLANE: &CStr = c"IOService";
const SEARCH_RECURSIVELY: u32 = 1;
const SEARCH_PARENTS: u32 = 2;

/// An object of the I/O registry.
#[derive(Debug)]
pub(crate) struct IoObject(u32);

impl Drop for IoObject {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference.
        unsafe { IOObjectRelease(self.0) };
    }
}

fn drain(iterator: u32) -> Vec<IoObject> {
    let iterator = IoObject(iterator);
    let mut out = Vec::new();
    loop {
        // SAFETY: a live iterator; each object returned is owned by us.
        let next = unsafe { IOIteratorNext(iterator.0) };
        if next == 0 {
            return out;
        }
        out.push(IoObject(next));
    }
}

/// Every service of `class` (or a class derived from it).
pub(crate) fn io_services(class: &CStr) -> Vec<IoObject> {
    let mut iterator = 0;
    // SAFETY: the matching dictionary is consumed by the call.
    let r = unsafe {
        let matching = IOServiceMatching(class.as_ptr());
        if matching.is_null() {
            return Vec::new();
        }
        IOServiceGetMatchingServices(0, matching, &mut iterator)
    };
    if r != 0 || iterator == 0 {
        return Vec::new();
    }
    drain(iterator)
}

impl IoObject {
    pub(crate) fn raw(&self) -> u32 {
        self.0
    }

    pub(crate) fn property(&self, key: &str) -> Option<Cf> {
        // SAFETY: a live entry; the result is ours.
        unsafe {
            Cf::owned(IORegistryEntryCreateCFProperty(
                self.0,
                Cf::string(key).raw(),
                std::ptr::null(),
                0,
            ))
        }
    }

    fn search(&self, key: &str, options: u32) -> Option<Cf> {
        // SAFETY: a live entry; the result is ours.
        unsafe {
            Cf::owned(IORegistryEntrySearchCFProperty(
                self.0,
                SERVICE_PLANE.as_ptr(),
                Cf::string(key).raw(),
                std::ptr::null(),
                options,
            ))
        }
    }

    /// `key` of this entry or the first one below it that has it.
    pub(crate) fn below(&self, key: &str) -> Option<Cf> {
        self.search(key, SEARCH_RECURSIVELY)
    }

    /// `key` of this entry or the nearest one above it that has it.
    pub(crate) fn above(&self, key: &str) -> Option<Cf> {
        self.search(key, SEARCH_RECURSIVELY | SEARCH_PARENTS)
    }

    pub(crate) fn children(&self) -> Vec<IoObject> {
        let mut iterator = 0;
        // SAFETY: a live entry.
        let r = unsafe {
            IORegistryEntryGetChildIterator(self.0, SERVICE_PLANE.as_ptr(), &mut iterator)
        };
        if r != 0 || iterator == 0 {
            return Vec::new();
        }
        drain(iterator)
    }

    pub(crate) fn parent(&self) -> Option<IoObject> {
        let mut parent = 0;
        // SAFETY: a live entry; the parent returned is owned by us.
        let r =
            unsafe { IORegistryEntryGetParentEntry(self.0, SERVICE_PLANE.as_ptr(), &mut parent) };
        (r == 0 && parent != 0).then_some(IoObject(parent))
    }

    pub(crate) fn id(&self) -> u64 {
        let mut id = 0;
        // SAFETY: a live entry.
        unsafe { IORegistryEntryGetRegistryEntryID(self.0, &mut id) };
        id
    }
}

/// The descriptions of the power sources (batteries, UPSes).
pub(crate) fn power_sources() -> Vec<Cf> {
    // SAFETY: Copy functions return owned objects, the Get function one that
    // lives as long as `info`, which is retained at once.
    unsafe {
        let Some(info) = Cf::owned(IOPSCopyPowerSourcesInfo()) else {
            return Vec::new();
        };
        let Some(list) = Cf::owned(IOPSCopyPowerSourcesList(info.raw())) else {
            return Vec::new();
        };
        list.items()
            .iter()
            .filter_map(|s| Cf::borrowed(IOPSGetPowerSourceDescription(info.raw(), s.raw())))
            .collect()
    }
}

/// Takes a power assertion of `kind`; its ID.
pub(crate) fn hold_awake(kind: &str, reason: &str) -> Result<u32> {
    const LEVEL_ON: u32 = 255;
    let mut id = 0;
    // SAFETY: live strings; the ID is written on success.
    let r = unsafe {
        IOPMAssertionCreateWithName(
            Cf::string(kind).raw(),
            LEVEL_ON,
            Cf::string(reason).raw(),
            &mut id,
        )
    };
    if r == 0 {
        Ok(id)
    } else {
        Err(Error::Nt {
            call: "IOPMAssertionCreateWithName",
            status: r as u32,
        })
    }
}

pub(crate) fn release_awake(id: u32) {
    // SAFETY: an ID from `hold_awake`; an unknown one is refused.
    unsafe { IOPMAssertionRelease(id) };
}

// ---------------------------------------------------------------- Core Graphics

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFTypeRef;
    fn CGGetActiveDisplayList(max: u32, out: *mut u32, count: *mut u32) -> c_int;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> Point;
}

/// A window of the window server's list.
#[derive(Debug, Clone)]
pub(crate) struct ServerWindow {
    pub number: i64,
    pub pid: u32,
    /// 0 for ordinary windows; the menu bar, Dock and overlays have others.
    pub layer: i64,
    /// Empty without the Screen Recording permission.
    pub title: String,
    pub bounds: Rect,
    pub on_screen: bool,
}

/// The windows of this login session, front to back.
pub(crate) fn server_windows(on_screen_only: bool) -> Vec<ServerWindow> {
    // kCGWindowListOptionOnScreenOnly, and all windows; without the desktop.
    let options = u32::from(on_screen_only) | 16;
    // SAFETY: a Copy function.
    let Some(list) = (unsafe { Cf::owned(CGWindowListCopyWindowInfo(options, 0)) }) else {
        return Vec::new();
    };
    list.items()
        .iter()
        .filter_map(|w| {
            let b = w.get("kCGWindowBounds")?;
            let side = |k: &str| b.get(k).and_then(|v| v.float()).unwrap_or(0.0);
            Some(ServerWindow {
                number: w.get("kCGWindowNumber")?.int()?,
                pid: u32::try_from(w.get("kCGWindowOwnerPID")?.int()?).ok()?,
                layer: w.get("kCGWindowLayer")?.int()?,
                title: w
                    .get("kCGWindowName")
                    .and_then(|t| t.text())
                    .unwrap_or_default(),
                bounds: Rect {
                    x: side("X"),
                    y: side("Y"),
                    w: side("Width"),
                    h: side("Height"),
                },
                on_screen: w
                    .get("kCGWindowIsOnscreen")
                    .and_then(|v| v.bool())
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// The displays, in points from the main one's top left corner.
pub(crate) fn displays() -> Vec<Rect> {
    let mut ids = [0u32; 32];
    let mut n = 0;
    // SAFETY: room for the number of displays given.
    let r = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if r != 0 {
        return Vec::new();
    }
    ids[..n as usize]
        .iter()
        // SAFETY: takes a display ID by value.
        .map(|id| unsafe { CGDisplayBounds(*id) })
        .collect()
}

/// Where the mouse pointer is, in the same points as [`displays`].
pub(crate) fn pointer() -> Option<(f64, f64)> {
    // SAFETY: an event made without a source reports the current position.
    unsafe {
        let event = Cf::owned(CGEventCreate(std::ptr::null()))?;
        let p = CGEventGetLocation(event.raw());
        Some((p.x, p.y))
    }
}
