//! The System Management Controller: fans, temperatures and power.
//!
//! Reading needs no special rights. Writing needs root, and since M3 also
//! that macOS lets go of the fans first: `thermalmonitord` owns them (mode
//! 3) and the controller refuses other writers until `Ftst` is set, after
//! which it takes the daemon several seconds to give way. Which steps to
//! take when is the caller's business; here is one access at a time.

use std::ffi::{c_int, c_void};

use crate::{Error, Result};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Version {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Limits {
    version: u16,
    length: u16,
    cpu: u32,
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Info {
    size: u32,
    kind: u32,
    attributes: u8,
}

/// `SMCKeyData_t`, the driver's request and reply.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Message {
    key: u32,
    version: Version,
    limits: Limits,
    info: Info,
    result: u8,
    status: u8,
    command: u8,
    index: u32,
    bytes: [u8; 32],
}
const _: () = assert!(size_of::<Message>() == 80);

const HANDLE_EVENT: u32 = 2;
const READ: u8 = 5;
const WRITE: u8 = 6;
const KEY_AT: u8 = 8;
const KEY_INFO: u8 = 9;

/// The controller's answer while another owner holds a key.
const RESULT_HELD: u8 = 0x82;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connection: *mut u32) -> c_int;
    fn IOServiceClose(connection: u32) -> c_int;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> c_int;
}

/// A key's four characters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(u32);

impl Key {
    pub const fn new(name: &[u8; 4]) -> Self {
        Self(u32::from_be_bytes(*name))
    }

    /// `F{fan}{suffix}`, such as "F0Ac".
    pub fn fan(fan: u8, suffix: &[u8; 2]) -> Self {
        Self(u32::from_be_bytes([b'F', b'0' + fan, suffix[0], suffix[1]]))
    }

    pub fn bytes(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.bytes()))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

/// Why a write did not happen.
#[derive(Debug)]
pub enum WriteError {
    /// macOS holds the key for now.
    Held,
    Failed(Error),
}

/// A connection to the controller.
#[derive(Debug)]
pub struct Smc {
    connection: u32,
}

impl Drop for Smc {
    fn drop(&mut self) {
        // SAFETY: a connection this value opened.
        unsafe { IOServiceClose(self.connection) };
    }
}

fn status(call: &'static str, r: c_int) -> Error {
    const NOT_PRIVILEGED: u32 = 0xE000_02C1;
    if r as u32 == NOT_PRIVILEGED {
        Error::errno(call, libc::EPERM)
    } else {
        Error::Nt {
            call,
            status: r as u32,
        }
    }
}

impl Smc {
    pub fn open() -> Result<Self> {
        let service = crate::ffi::io_services(c"AppleSMC")
            .into_iter()
            .next()
            .ok_or_else(crate::unsupported)?;
        let mut connection = 0;
        // SAFETY: a live service, this task, and room for the connection.
        #[allow(deprecated)]
        let r = unsafe { IOServiceOpen(service.raw(), libc::mach_task_self(), 0, &mut connection) };
        if r == 0 {
            Ok(Self { connection })
        } else {
            Err(status("IOServiceOpen", r))
        }
    }

    /// One exchange; the controller's own result byte is left to the caller.
    fn exchange(&self, request: &Message) -> Result<Message> {
        let mut reply = Message::default();
        let mut size = size_of::<Message>();
        // SAFETY: both structures have the sizes given.
        let r = unsafe {
            IOConnectCallStructMethod(
                self.connection,
                HANDLE_EVENT,
                (&raw const *request).cast(),
                size_of::<Message>(),
                (&raw mut reply).cast(),
                &mut size,
            )
        };
        if r == 0 {
            Ok(reply)
        } else {
            Err(status("AppleSMC", r))
        }
    }

    fn info(&self, key: Key) -> Result<Info> {
        let reply = self.exchange(&Message {
            key: key.0,
            command: KEY_INFO,
            ..Default::default()
        })?;
        if reply.result != 0 || reply.info.size == 0 || reply.info.size > 32 {
            return Err(Error::Nt {
                call: "SMC key",
                status: u32::from(reply.result),
            });
        }
        Ok(reply.info)
    }

    pub fn has(&self, key: Key) -> bool {
        self.info(key).is_ok()
    }

    /// The key's value as a number; `None` when it is missing or of a type
    /// that is not one.
    pub fn read(&self, key: Key) -> Option<f64> {
        let info = self.info(key).ok()?;
        let reply = self
            .exchange(&Message {
                key: key.0,
                info,
                command: READ,
                ..Default::default()
            })
            .ok()?;
        if reply.result != 0 {
            return None;
        }
        decode(info.kind.to_be_bytes(), &reply.bytes[..info.size as usize])
    }

    /// Writes a number in the key's own type.
    pub fn write(&self, key: Key, value: f64) -> std::result::Result<(), WriteError> {
        let info = self.info(key).map_err(WriteError::Failed)?;
        let bytes = encode(info.kind.to_be_bytes(), info.size, value)
            .ok_or_else(|| WriteError::Failed(crate::unsupported()))?;
        let reply = self
            .exchange(&Message {
                key: key.0,
                info,
                command: WRITE,
                bytes,
                ..Default::default()
            })
            .map_err(WriteError::Failed)?;
        match reply.result {
            0 => Ok(()),
            RESULT_HELD => Err(WriteError::Held),
            other => Err(WriteError::Failed(Error::Nt {
                call: "SMC write",
                status: u32::from(other),
            })),
        }
    }

    /// Every key the controller has.
    pub fn keys(&self) -> Vec<Key> {
        let count = self.read(Key::new(b"#KEY")).unwrap_or(0.0) as u32;
        (0..count.min(20_000))
            .filter_map(|index| {
                let reply = self
                    .exchange(&Message {
                        command: KEY_AT,
                        index,
                        ..Default::default()
                    })
                    .ok()?;
                (reply.result == 0).then_some(Key(reply.key))
            })
            .collect()
    }
}

/// Readings outside this are of sensors that are off or not thermometers.
const PLAUSIBLE: std::ops::Range<f64> = 5.0..125.0;

/// The temperature sensors whose key `wanted` accepts, in degrees Celsius.
/// The list of keys, which takes thousands of exchanges, is read once.
pub fn temperatures(wanted: impl Fn(&[u8; 4]) -> bool) -> Vec<(Key, f64)> {
    static KEYS: std::sync::OnceLock<Vec<Key>> = std::sync::OnceLock::new();
    let Ok(smc) = Smc::open() else {
        return Vec::new();
    };
    let keys = KEYS.get_or_init(|| {
        let mut keys = smc.keys();
        keys.retain(|k| {
            k.bytes()[0] == b'T'
                && smc
                    .info(*k)
                    .is_ok_and(|i| matches!(&i.kind.to_be_bytes(), b"flt " | b"sp78"))
        });
        keys
    });
    keys.iter()
        .filter(|k| wanted(&k.bytes()))
        .filter_map(|k| Some((*k, smc.read(*k).filter(|t| PLAUSIBLE.contains(t))?)))
        .collect()
}

/// Numbers are big-endian, except the `flt ` and `ioft` ones Apple silicon
/// introduced.
fn decode(kind: [u8; 4], b: &[u8]) -> Option<f64> {
    let unsigned =
        || (b.len() <= 8).then(|| b.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b)) as f64);
    let v = match &kind {
        b"flt " => f64::from(f32::from_le_bytes(b.try_into().ok()?)),
        b"ioft" => u64::from_le_bytes(b.try_into().ok()?) as f64 / 65_536.0,
        b"ui8 " | b"ui16" | b"ui32" | b"flag" => unsigned()?,
        // fpXY and spXY: Y (hexadecimal) fraction bits.
        [b'f', b'p', _, y] => unsigned()? / f64::from(1u32 << (*y as char).to_digit(16)?),
        [b's', b'p', _, y] => {
            let v = i16::from_be_bytes(b.try_into().ok()?);
            f64::from(v) / f64::from(1u32 << (*y as char).to_digit(16)?)
        }
        _ => return None,
    };
    v.is_finite().then_some(v)
}

fn encode(kind: [u8; 4], size: u32, value: f64) -> Option<[u8; 32]> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let mut out = [0u8; 32];
    match (&kind, size) {
        (b"flt ", 4) => out[..4].copy_from_slice(&(value as f32).to_le_bytes()),
        (b"ui8 " | b"flag", 1) => out[0] = value as u8,
        (b"ui16", 2) => out[..2].copy_from_slice(&(value as u16).to_be_bytes()),
        (b"fpe2", 2) => out[..2].copy_from_slice(&((value * 4.0) as u16).to_be_bytes()),
        _ => return None,
    }
    Some(out)
}

// ---------------------------------------------------------------- sleep

/// What the system is about to do or has done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPower {
    /// Sleep waits until the handler returns.
    WillSleep,
    Woke,
}

type Handler = Box<dyn Fn(SystemPower) + Send>;

struct Observer {
    handler: Handler,
    root: std::cell::Cell<u32>,
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        context: *mut c_void,
        port: *mut *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, u32, *mut c_void),
        notifier: *mut u32,
    ) -> u32;
    fn IOAllowPowerChange(root: u32, id: isize) -> c_int;
    fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> *const c_void;
    fn CFRunLoopAddSource(run_loop: *const c_void, source: *const c_void, mode: *const c_void);
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: *const c_void;
}

const CAN_SLEEP: u32 = 0xE000_0270;
const WILL_SLEEP: u32 = 0xE000_0280;
const HAS_POWERED_ON: u32 = 0xE000_0300;

extern "C" fn power_changed(context: *mut c_void, _service: u32, message: u32, id: *mut c_void) {
    // SAFETY: `context` is the observer leaked in `watch_system_power`.
    let observer = unsafe { &*context.cast::<Observer>() };
    let tell = |event| {
        // A panic must not cross into C, nor keep the Mac from sleeping.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (observer.handler)(event);
        }));
    };
    match message {
        WILL_SLEEP => tell(SystemPower::WillSleep),
        HAS_POWERED_ON => tell(SystemPower::Woke),
        CAN_SLEEP => {}
        _ => return,
    }
    if message != HAS_POWERED_ON {
        // SAFETY: the port and notification this callback was given.
        unsafe { IOAllowPowerChange(observer.root.get(), id as isize) };
    }
}

/// Calls `handler` around sleep, from a thread that lives as long as the
/// process. `false` when macOS does not offer the notifications.
pub fn watch_system_power(handler: impl Fn(SystemPower) + Send + 'static) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("system-power".into())
        .spawn(move || {
            let observer = Box::leak(Box::new(Observer {
                handler: Box::new(handler),
                root: std::cell::Cell::new(0),
            }));
            let mut port = std::ptr::null_mut();
            let mut notifier = 0;
            // SAFETY: the observer lives forever, and callbacks come only
            // from this thread's run loop, after `root` is set.
            unsafe {
                let context = (&raw mut *observer).cast();
                let root =
                    IORegisterForSystemPower(context, &mut port, power_changed, &mut notifier);
                let _ = tx.send(root != 0);
                if root == 0 {
                    return;
                }
                (*context.cast::<Observer>()).root.set(root);
                CFRunLoopAddSource(
                    CFRunLoopGetCurrent(),
                    IONotificationPortGetRunLoopSource(port),
                    kCFRunLoopCommonModes,
                );
                CFRunLoopRun();
            }
        });
    started.is_ok() && rx.recv().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip_in_their_types() {
        let rpm = encode(*b"flt ", 4, 2350.5).unwrap();
        assert_eq!(decode(*b"flt ", &rpm[..4]), Some(2350.5));
        let rpm = encode(*b"fpe2", 2, 2000.25).unwrap();
        assert_eq!(rpm[..2], [0x1f, 0x41]);
        assert_eq!(decode(*b"fpe2", &rpm[..2]), Some(2000.25));
        assert_eq!(decode(*b"sp78", &[0x2d, 0x80]), Some(45.5));
        assert_eq!(decode(*b"ui32", &[0, 0, 1, 0]), Some(256.0));
        assert_eq!(decode(*b"ioft", &0x2d_8000u64.to_le_bytes()), Some(45.5));
        assert_eq!(decode(*b"ch8*", &[1, 2]), None);
        assert_eq!(encode(*b"flt ", 4, f64::NAN), None);
        assert_eq!(encode(*b"ui8 ", 4, 1.0), None);
        assert_eq!(Key::fan(1, b"Ac").to_string(), "F1Ac");
    }

    #[test]
    fn reads_this_mac_without_root() {
        // Virtual machines have no controller.
        let Ok(smc) = Smc::open() else { return };
        assert!(smc.keys().len() > 10);
        assert!(smc.read(Key::new(b"zzzz")).is_none());
    }
}
