//! NVMe health: the drive's own log, which the storage driver hands to any
//! program through a plug-in interface (what Disk Utility's SMART status
//! comes from). The drive is only asked, never written to.

use std::ffi::c_void;

use crate::ffi::IoObject;

#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    pub critical: u8,
    pub temperature: Option<f64>,
    pub spare: Option<u8>,
    pub used: u8,
    pub read_units: u128,
    pub written_units: u128,
    pub power_cycles: u128,
    pub hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
}

/// The size of the SMART / Health Information log page.
const LOG_SIZE: usize = 512;

/// The health of `/dev/disk{number}`; an error for a drive that is not
/// NVMe or whose driver keeps the log to itself.
pub fn read(number: u32) -> Result<Health, String> {
    let (_, driver) = crate::disk::drivers()
        .into_iter()
        .find(|(n, _)| *n == number)
        .ok_or("The disk is gone")?;
    let device = capable(driver).ok_or("The disk has no NVMe health log")?;
    parse(&log(&device)?).ok_or_else(|| "The NVMe health log is empty".into())
}

/// The device behind a block storage driver that offers the log.
fn capable(driver: IoObject) -> Option<IoObject> {
    let mut entry = driver;
    for _ in 0..8 {
        if entry
            .property("NVMe SMART Capable")
            .and_then(|v| v.bool())
            .unwrap_or(false)
        {
            return Some(entry);
        }
        entry = entry.parent()?;
    }
    None
}

/// Reads the log page (NVMe base specification, log 02h).
fn parse(log: &[u8; LOG_SIZE]) -> Option<Health> {
    if log.iter().all(|b| *b == 0) {
        return None;
    }
    let counter = |at: usize| {
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&log[at..at + 16]);
        u128::from_le_bytes(bytes)
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    Some(Health {
        critical: log[0],
        // 0 is a drive without a sensor.
        temperature: (kelvin > 0).then(|| f64::from(kelvin) - 273.0),
        spare: (log[3] <= 100).then_some(log[3]),
        used: log[5],
        read_units: counter(32),
        written_units: counter(48),
        power_cycles: counter(112),
        hours: counter(128),
        unsafe_shutdowns: counter(144),
        media_errors: counter(160),
    })
}

type Uuid = [u8; 16];

/// An interface identifier, passed by value as `CFUUIDBytes`.
#[repr(C)]
#[derive(Clone, Copy)]
struct UuidBytes(Uuid);

/// `kIONVMeSMARTUserClientTypeID`.
const SMART_CLIENT: Uuid = [
    0xAA, 0x0F, 0xA6, 0xF9, 0xC2, 0xD6, 0x45, 0x7F, 0xB1, 0x0B, 0x59, 0xA1, 0x32, 0x53, 0x29, 0x2F,
];
/// `kIONVMeSMARTInterfaceID`.
const SMART_INTERFACE: Uuid = [
    0xCC, 0xD1, 0xDB, 0x19, 0xFD, 0x9A, 0x4D, 0xAF, 0xBF, 0x95, 0x12, 0x45, 0x4B, 0x23, 0x0A, 0xB6,
];
/// `kIOCFPlugInInterfaceID`.
const PLUG_IN_INTERFACE: Uuid = [
    0xC2, 0x44, 0xE8, 0x58, 0x10, 0x9C, 0x11, 0xD4, 0x91, 0xD4, 0x00, 0x50, 0xE4, 0xC6, 0x42, 0x6F,
];

/// What every such interface starts with (`IUNKNOWN_C_GUTS`).
#[repr(C)]
struct Unknown {
    reserved: *mut c_void,
    query_interface:
        unsafe extern "C" fn(this: *mut c_void, id: UuidBytes, out: *mut *mut c_void) -> i32,
    add_ref: unsafe extern "C" fn(this: *mut c_void) -> u32,
    release: unsafe extern "C" fn(this: *mut c_void) -> u32,
}

/// `IONVMeSMARTInterface`, as far as it is used.
#[repr(C)]
struct SmartInterface {
    unknown: Unknown,
    version: u16,
    revision: u16,
    read_data: unsafe extern "C" fn(this: *mut c_void, log: *mut c_void) -> i32,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    /// Uniqued by Core Foundation and never released.
    fn CFUUIDCreateFromUUIDBytes(alloc: *const c_void, bytes: UuidBytes) -> *const c_void;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOCreatePlugInInterfaceForService(
        service: u32,
        plug_in: *const c_void,
        interface: *const c_void,
        out: *mut *mut *mut Unknown,
        score: *mut i32,
    ) -> i32;
    fn IODestroyPlugInInterface(interface: *mut *mut Unknown) -> i32;
}

struct PlugIn(*mut *mut Unknown);

impl Drop for PlugIn {
    fn drop(&mut self) {
        // SAFETY: made by `IOCreatePlugInInterfaceForService`, once.
        unsafe { IODestroyPlugInInterface(self.0) };
    }
}

struct Smart(*mut *mut SmartInterface);

impl Drop for Smart {
    fn drop(&mut self) {
        // SAFETY: a live interface this value owns one reference to.
        unsafe { ((**self.0).unknown.release)(self.0.cast()) };
    }
}

fn uuid(bytes: Uuid) -> Option<crate::ffi::Cf> {
    // SAFETY: a Create function that takes no pointers of ours.
    unsafe {
        crate::ffi::Cf::owned(CFUUIDCreateFromUUIDBytes(
            std::ptr::null(),
            UuidBytes(bytes),
        ))
    }
}

fn log(device: &IoObject) -> Result<[u8; LOG_SIZE], String> {
    const FAILED: &str = "The storage driver did not hand out the NVMe health log";
    let (client, interface) = (
        uuid(SMART_CLIENT).ok_or(FAILED)?,
        uuid(PLUG_IN_INTERFACE).ok_or(FAILED)?,
    );
    let mut plug_in = std::ptr::null_mut();
    let mut score = 0;
    // SAFETY: a live service and identifiers; the plug-in is written on
    // success and destroyed by `PlugIn`.
    let r = unsafe {
        IOCreatePlugInInterfaceForService(
            device.raw(),
            client.raw(),
            interface.raw(),
            &mut plug_in,
            &mut score,
        )
    };
    if r != 0 || plug_in.is_null() {
        return Err(format!("{FAILED} (0x{r:08x})"));
    }
    let plug_in = PlugIn(plug_in);
    let mut smart = std::ptr::null_mut();
    // SAFETY: a live plug-in; the interface is written on success and is
    // the one asked for by its identifier.
    let r = unsafe {
        ((**plug_in.0).query_interface)(plug_in.0.cast(), UuidBytes(SMART_INTERFACE), &mut smart)
    };
    if r != 0 || smart.is_null() {
        return Err(FAILED.into());
    }
    let smart = Smart(smart.cast());
    let mut log = [0u8; LOG_SIZE];
    // SAFETY: a live interface; the buffer has the log's size.
    let r = unsafe { ((**smart.0).read_data)(smart.0.cast(), log.as_mut_ptr().cast()) };
    if r != 0 {
        return Err(format!("{FAILED} (0x{r:08x})"));
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout of a log an Apple SSD gave, with other numbers.
    fn sample() -> [u8; LOG_SIZE] {
        let mut log = [0; LOG_SIZE];
        log[..6].copy_from_slice(&[0, 0x37, 0x01, 100, 99, 8]);
        log[32..36].copy_from_slice(&800_000_000u32.to_le_bytes());
        log[48..52].copy_from_slice(&400_000_000u32.to_le_bytes());
        log[112..114].copy_from_slice(&900u16.to_le_bytes());
        log[128..130].copy_from_slice(&5000u16.to_le_bytes());
        log[144] = 60;
        log
    }

    #[test]
    fn reads_the_log_page() {
        let h = parse(&sample()).unwrap();
        assert_eq!(h.critical, 0);
        assert_eq!(h.temperature, Some(38.0));
        assert_eq!((h.spare, h.used), (Some(100), 8));
        assert_eq!((h.read_units, h.written_units), (800_000_000, 400_000_000));
        assert_eq!((h.power_cycles, h.hours), (900, 5000));
        assert_eq!((h.unsafe_shutdowns, h.media_errors), (60, 0));
    }

    #[test]
    fn values_the_drive_does_not_give_stay_unknown() {
        let mut log = sample();
        log[1..3].fill(0);
        log[3] = 255;
        let h = parse(&log).unwrap();
        assert_eq!((h.temperature, h.spare), (None, None));
        assert_eq!(parse(&[0; LOG_SIZE]), None);
    }

    #[test]
    fn only_drives_with_a_log_answer() {
        for (number, driver) in crate::disk::drivers() {
            // A virtual Mac's disk has no log.
            if capable(driver).is_some() {
                let h = read(number).unwrap();
                assert!(h.temperature.is_none_or(|t| (-40.0..125.0).contains(&t)));
            } else {
                assert!(read(number).is_err());
            }
        }
        assert!(read(4000).is_err());
    }
}
