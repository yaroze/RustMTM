//! Per-process control: terminate, suspend, priority, affinity, EcoQoS,
//! memory dumps.

use std::ops::BitOr;
use std::path::Path;
use std::time::Duration;

use crate::ffi;
use crate::process::{Entry, lookup};
use crate::{Error, Result};

/// Access rights requested when opening a process. macOS decides at each
/// call instead; only the right to change a process is checked on opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access(u32);

impl Access {
    const CONTROL: u32 = 1;

    pub const QUERY: Self = Self(0);
    pub const QUERY_INFORMATION: Self = Self(0);
    pub const TERMINATE: Self = Self(Self::CONTROL);
    pub const SUSPEND_RESUME: Self = Self(Self::CONTROL);
    pub const SET_INFORMATION: Self = Self(Self::CONTROL);
    pub const SET_LIMITED_INFORMATION: Self = Self(Self::CONTROL);
    pub const SET_QUOTA: Self = Self(Self::CONTROL);
    pub const SYNCHRONIZE: Self = Self(0);
    pub const DUP_HANDLE: Self = Self(0);
    pub const READ_PARAMETERS: Self = Self(0);
    pub const DUMP: Self = Self(Self::CONTROL);
    pub const DUMP_CLONE: Self = Self(Self::CONTROL);
}

impl BitOr for Access {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PriorityClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl PriorityClass {
    /// The nice value that stands for the class.
    fn nice(self) -> i32 {
        match self {
            Self::Idle => 19,
            Self::BelowNormal => 10,
            Self::Normal => 0,
            Self::AboveNormal => -5,
            Self::High => -10,
            Self::Realtime => -20,
        }
    }

    fn from_nice(nice: i32) -> Self {
        match crate::process::base_priority(nice) {
            4 => Self::Idle,
            6 => Self::BelowNormal,
            10 => Self::AboveNormal,
            13 => Self::High,
            24 => Self::Realtime,
            _ => Self::Normal,
        }
    }
}

/// Power throttling (EcoQoS) state of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EcoQos {
    /// Windows decides (the default for every process).
    SystemManaged,
    /// Always throttled — "Efficiency mode".
    On,
    /// Explicitly opted out of throttling.
    Off,
}

/// A process's I/O priority, in Task Manager's words.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum IoPriority {
    /// `IoPriorityVeryLow`, used by background mode.
    Background,
    Low,
    Normal,
    High,
    Critical,
}

impl IoPriority {
    /// The `IO_PRIORITY_HINT` value.
    pub fn hint(self) -> u32 {
        match self {
            Self::Background => 0,
            Self::Low => 1,
            Self::Normal => 2,
            Self::High => 3,
            Self::Critical => 4,
        }
    }

    /// From an `IO_PRIORITY_HINT`.
    pub fn from_hint(hint: u32) -> Option<Self> {
        Some(match hint {
            0 => Self::Background,
            1 => Self::Low,
            2 => Self::Normal,
            3 => Self::High,
            4 => Self::Critical,
            _ => return None,
        })
    }
}

/// A process's memory priority: how soon Windows repurposes its standby
/// pages for other programs (the lower, the sooner).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MemoryPriority {
    VeryLow,
    Low,
    Medium,
    BelowNormal,
    Normal,
}

impl MemoryPriority {
    /// The `MEMORY_PRIORITY_*` value.
    pub fn value(self) -> u32 {
        match self {
            Self::VeryLow => 1,
            Self::Low => 2,
            Self::Medium => 3,
            Self::BelowNormal => 4,
            Self::Normal => 5,
        }
    }

    /// From a `MEMORY_PRIORITY_*` value; the lowest (0) reads as very low.
    pub fn from_value(value: u32) -> Option<Self> {
        Some(match value {
            0 | 1 => Self::VeryLow,
            2 => Self::Low,
            3 => Self::Medium,
            4 => Self::BelowNormal,
            5 => Self::Normal,
            _ => return None,
        })
    }
}

/// Lowers (`true`) or restores this process's memory priority. With a low
/// priority, Windows repurposes its standby pages before other programs'.
/// Nothing is freed or paged out by this call itself.
pub fn set_own_memory_priority(_low: bool) -> Result<()> {
    Err(crate::unsupported())
}

/// The instruction set a process runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Architecture {
    X86,
    X64,
    Arm,
    Arm64,
    Other(u16),
}

impl Architecture {
    /// From an `IMAGE_FILE_MACHINE_*` value.
    pub fn from_machine(machine: u16) -> Self {
        match machine {
            0x014c => Self::X86,
            0x8664 => Self::X64,
            0x01c0 | 0x01c4 => Self::Arm,
            0xaa64 => Self::Arm64,
            other => Self::Other(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::X86 => "x86".into(),
            Self::X64 => "x64".into(),
            Self::Arm => "ARM".into(),
            Self::Arm64 => "ARM64".into(),
            Self::Other(m) => format!("0x{m:04x}"),
        }
    }
}

/// The mandatory integrity level of a process's token: what it may write to.
/// Sandboxed browsers run Low or Untrusted, ordinary programs Medium,
/// programs run as administrator High, services System.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Integrity {
    Untrusted,
    Low,
    Medium,
    MediumPlus,
    High,
    System,
    Protected,
    /// A level between the well-known ones, as its relative identifier.
    Other(u32),
}

impl Integrity {
    /// From the last relative identifier of the token's mandatory label.
    pub fn from_rid(rid: u32) -> Self {
        match rid {
            0x0000 => Self::Untrusted,
            0x1000 => Self::Low,
            0x2000 => Self::Medium,
            0x2100 => Self::MediumPlus,
            0x3000 => Self::High,
            0x4000 => Self::System,
            0x5000 => Self::Protected,
            other => Self::Other(other),
        }
    }

    /// The relative identifier the level stands for.
    pub fn rid(self) -> u32 {
        match self {
            Self::Untrusted => 0x0000,
            Self::Low => 0x1000,
            Self::Medium => 0x2000,
            Self::MediumPlus => 0x2100,
            Self::High => 0x3000,
            Self::System => 0x4000,
            Self::Protected => 0x5000,
            Self::Other(rid) => rid,
        }
    }
}

/// By trust, as the relative identifier says: `Other(0x2010)` (a UIAccess
/// Medium) sits between Medium and High, not above Protected.
impl Ord for Integrity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let key = |i: &Self| (i.rid(), matches!(i, Self::Other(_)));
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for Integrity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A process, identified by its PID and start time: macOS has no handles
/// that keep a PID from being reused, so every change checks both again.
#[derive(Debug)]
pub struct ProcessHandle {
    pid: u32,
    create_time: i64,
}

const PROC_PIDVNODEPATHINFO: i32 = 9;

impl ProcessHandle {
    pub fn open(pid: u32, access: Access) -> Result<Self> {
        let entry = lookup(pid)?;
        if access.0 & Access::CONTROL != 0 {
            // SAFETY: signal 0 only checks the right to send one.
            let r = unsafe { libc::kill(pid as i32, 0) };
            if pid == 0 || r != 0 {
                return Err(if pid == 0 {
                    Error::errno("kill", libc::EPERM)
                } else {
                    Error::last("kill")
                });
            }
        }
        Ok(Self {
            pid,
            create_time: entry.create_time,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The process table's entry, if it is still the process opened.
    fn entry(&self) -> Result<Entry> {
        let entry = lookup(self.pid)?;
        if entry.create_time == self.create_time {
            Ok(entry)
        } else {
            Err(Error::Reused { pid: self.pid })
        }
    }

    fn signal(&self, signal: i32) -> Result<()> {
        self.entry()?;
        // 0 and negative numbers address whole process groups.
        if self.pid == 0 || self.pid > i32::MAX as u32 {
            return Err(Error::errno("kill", libc::EPERM));
        }
        // SAFETY: takes no pointers.
        if unsafe { libc::kill(self.pid as i32, signal) } == 0 {
            Ok(())
        } else {
            Err(Error::last("kill"))
        }
    }

    /// GDI and USER objects: Windows only.
    pub fn gui_objects(&self) -> (u32, u32) {
        (0, 0)
    }

    /// Creation time as a FILETIME value; identifies the process across PID reuse.
    pub fn create_time(&self) -> Result<i64> {
        Ok(self.create_time)
    }

    pub fn image_path(&self) -> Result<String> {
        self.entry()?;
        ffi::pid_path(self.pid)
    }

    /// Arguments and environment, NUL-separated, as the process received
    /// them. Refused for other accounts' processes without root.
    fn arguments(&self) -> Result<(Vec<String>, Vec<String>)> {
        self.entry()?;
        let mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, self.pid as i32];
        let bytes = ffi::sysctl_bytes("kern.procargs2", &mib)
            // The kernel reports a refusal as an invalid argument.
            .map_err(|e| match &e {
                Error::Os { source, .. } if source.raw_os_error() == Some(libc::EINVAL) => {
                    Error::errno("kern.procargs2", libc::EPERM)
                }
                _ => e,
            })?;
        Ok(split_arguments(&bytes))
    }

    /// The command line the process was started with, quoted where an
    /// argument has spaces.
    pub fn command_line(&self) -> Result<String> {
        Ok(self
            .arguments()?
            .0
            .iter()
            .map(|a| quoted(a))
            .collect::<Vec<_>>()
            .join(" "))
    }

    /// The process's environment as `NAME=value` texts.
    pub(crate) fn environment_block(&self) -> Result<Vec<String>> {
        Ok(self.arguments()?.1)
    }

    /// The process's current (working) directory.
    pub fn current_directory(&self) -> Result<String> {
        self.entry()?;
        let info: libc::proc_vnodepathinfo = ffi::pid_info(self.pid, PROC_PIDVNODEPATHINFO, 0)?;
        let path = ffi::chars(info.pvi_cdir.vip_path.as_flattened());
        if path.is_empty() {
            Err(Error::errno("proc_pidinfo", libc::EPERM))
        } else {
            Ok(path)
        }
    }

    /// The account the process runs as.
    pub fn user(&self) -> Result<String> {
        let uid = self.entry()?.uid;
        Ok(crate::token::user_name(uid).unwrap_or_else(|| uid.to_string()))
    }

    /// Whether the process runs as root.
    pub fn elevated(&self) -> Result<bool> {
        Ok(self.entry()?.uid == 0)
    }

    /// The nearest thing to an integrity level: root is System, everything
    /// else Medium.
    pub fn integrity(&self) -> Result<Integrity> {
        Ok(if self.elevated()? {
            Integrity::System
        } else {
            Integrity::Medium
        })
    }

    /// The instruction set the process runs as; Rosetta runs x64 ones.
    pub fn architecture(&self) -> Result<Architecture> {
        const P_TRANSLATED: u32 = 0x20000;
        const KINFO_FLAGS: usize = 32;
        if cfg!(target_arch = "x86_64") && ffi::sysctl_u64("sysctl.proc_translated") != Some(1) {
            return Ok(Architecture::X64);
        }
        let mib = [
            libc::CTL_KERN,
            libc::KERN_PROC,
            libc::KERN_PROC_PID,
            self.pid as i32,
        ];
        let bytes = ffi::sysctl_bytes("kern.proc.pid", &mib)?;
        let flags = ffi::u32_at(&bytes, KINFO_FLAGS)
            .ok_or_else(|| Error::errno("kern.proc.pid", libc::ESRCH))?;
        Ok(if flags & P_TRANSLATED != 0 {
            Architecture::X64
        } else {
            Architecture::Arm64
        })
    }

    pub fn trim_working_set(&self) -> Result<()> {
        Err(crate::unsupported())
    }

    /// Whether ending this process would take the system down.
    pub fn is_critical(&self) -> Result<bool> {
        Ok(self.pid <= 1)
    }

    pub fn wait_exit(&self, timeout: Duration) -> Result<bool> {
        let started = std::time::Instant::now();
        loop {
            match self.entry() {
                Ok(e) if !e.zombie => {}
                Ok(_) | Err(Error::Reused { .. }) => return Ok(true),
                Err(e) if e.is_invalid_parameter() => return Ok(true),
                Err(e) => return Err(e),
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Ok(false);
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    pub fn write_dump(&self, _path: &Path) -> Result<bool> {
        Err(crate::unsupported())
    }

    /// Ends the process at once (`SIGKILL`), as Activity Monitor's Force
    /// Quit does. The exit code cannot be chosen.
    pub fn terminate(&self, _exit_code: u32) -> Result<()> {
        self.signal(libc::SIGKILL)
    }

    pub fn suspend(&self) -> Result<()> {
        self.signal(libc::SIGSTOP)
    }

    pub fn resume(&self) -> Result<()> {
        self.signal(libc::SIGCONT)
    }

    pub fn priority(&self) -> Result<PriorityClass> {
        Ok(PriorityClass::from_nice(i32::from(self.entry()?.nice)))
    }

    /// Sets the nice value. Without root it can only go up, so a priority
    /// once lowered cannot be raised again.
    pub fn set_priority(&self, priority: PriorityClass) -> Result<()> {
        self.entry()?;
        // SAFETY: takes no pointers.
        if unsafe { libc::setpriority(libc::PRIO_PROCESS, self.pid, priority.nice()) } == 0 {
            Ok(())
        } else {
            Err(Error::last("setpriority"))
        }
    }

    /// macOS has no processor affinity.
    pub fn affinity(&self) -> Result<(u64, u64)> {
        Err(crate::unsupported())
    }

    pub fn set_affinity(&self, _mask: u64) -> Result<()> {
        Err(crate::unsupported())
    }

    pub fn groups(&self) -> Result<Vec<u16>> {
        Ok(vec![0])
    }

    pub fn core_affinity(
        &self,
        _selection: crate::cpu::CoreSelection,
    ) -> std::result::Result<u64, String> {
        Err("macOS chooses the cores itself; programs cannot be tied to some".into())
    }

    /// Whether the process is in the background band, which on Apple
    /// silicon confines it to the efficiency cores.
    pub fn eco_qos(&self) -> Result<EcoQos> {
        self.entry()?;
        // SAFETY: takes no pointers. -1 is an error, never a state.
        match unsafe { libc::getpriority(PRIO_DARWIN_PROCESS, self.pid) } {
            0 => Ok(EcoQos::SystemManaged),
            1 => Ok(EcoQos::On),
            _ => Err(Error::last("getpriority")),
        }
    }

    pub fn set_eco_qos(&self, mode: EcoQos) -> Result<()> {
        self.entry()?;
        let band = if mode == EcoQos::On {
            PRIO_DARWIN_BG
        } else {
            0
        };
        // SAFETY: takes no pointers.
        if unsafe { libc::setpriority(PRIO_DARWIN_PROCESS, self.pid, band) } == 0 {
            Ok(())
        } else {
            Err(Error::last("setpriority"))
        }
    }

    pub fn set_io_priority(&self, _priority: IoPriority) -> Result<()> {
        Err(crate::unsupported())
    }

    pub fn io_priority(&self) -> Result<IoPriority> {
        Err(crate::unsupported())
    }

    pub fn memory_priority(&self) -> Result<MemoryPriority> {
        Err(crate::unsupported())
    }

    pub fn set_memory_priority(&self, _priority: MemoryPriority) -> Result<()> {
        Err(crate::unsupported())
    }

    pub fn set_normal_memory_priority(&self) -> Result<()> {
        Ok(())
    }

    pub fn package_full_name(&self) -> Result<Option<String>> {
        Ok(None)
    }

    pub fn default_cpu_sets(&self) -> Result<Vec<u32>> {
        Err(crate::unsupported())
    }

    pub fn set_default_cpu_sets(&self, _ids: &[u32]) -> Result<()> {
        Err(crate::unsupported())
    }

    pub fn lock_working_set(&self, _min_bytes: usize) -> Result<()> {
        Err(crate::unsupported())
    }
}

const PRIO_DARWIN_PROCESS: i32 = 4;
const PRIO_DARWIN_BG: i32 = 0x1000;

/// An argument as a shell would need it written.
fn quoted(argument: &str) -> String {
    if argument.is_empty() || argument.contains([' ', '\t', '"', '\'']) {
        format!("\"{}\"", argument.replace('"', "\\\""))
    } else {
        argument.to_owned()
    }
}

/// `KERN_PROCARGS2`: the argument count, the program's path, padding, the
/// arguments and then the environment, all NUL-terminated.
fn split_arguments(bytes: &[u8]) -> (Vec<String>, Vec<String>) {
    let count = ffi::u32_at(bytes, 0).unwrap_or(0) as usize;
    let rest = bytes.get(4..).unwrap_or_default();
    let path_end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
    let rest = &rest[path_end..];
    let start = rest.iter().position(|b| *b != 0).unwrap_or(rest.len());
    let mut texts = rest[start..]
        .split(|b| *b == 0)
        .map(|t| String::from_utf8_lossy(t).into_owned());
    let arguments = texts.by_ref().take(count).collect();
    let environment = texts.take_while(|t| !t.is_empty()).collect();
    (arguments, environment)
}

/// Lets the calling thread run ahead of ordinary ones, e.g. so a UI thread
/// keeps painting while workers are busy.
pub fn raise_current_thread() -> Result<()> {
    set_thread_class(QOS_CLASS_USER_INTERACTIVE)
}

/// Puts the calling thread in the background class: lowest CPU and I/O
/// priority, so long work such as scanning a disk never slows down the
/// machine or the window. Lasts until the thread exits.
pub fn enter_background_mode() -> Result<()> {
    set_thread_class(QOS_CLASS_BACKGROUND)
}

const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
const QOS_CLASS_BACKGROUND: u32 = 0x09;

fn set_thread_class(class: u32) -> Result<()> {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }
    // SAFETY: affects the calling thread only.
    match unsafe { pthread_set_qos_class_self_np(class, 0) } {
        0 => Ok(()),
        code => Err(Error::errno("pthread_set_qos_class_self_np", code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn stops_resumes_and_ends_a_child() {
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let h = ProcessHandle::open(child.id(), Access::TERMINATE).unwrap();
        assert!(h.image_path().unwrap().ends_with("/sleep"));
        assert_eq!(h.command_line().unwrap(), "/bin/sleep 30");
        h.suspend().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(h.entry().unwrap().stopped);
        h.resume().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!h.entry().unwrap().stopped);
        h.set_priority(PriorityClass::BelowNormal).unwrap();
        assert_eq!(h.priority().unwrap(), PriorityClass::BelowNormal);
        assert!(!h.wait_exit(Duration::from_millis(30)).unwrap());
        h.terminate(1).unwrap();
        assert!(h.wait_exit(Duration::from_secs(5)).unwrap());
        child.wait().unwrap();
        assert!(h.terminate(1).is_err());
    }

    #[test]
    fn reads_this_process() {
        let h = ProcessHandle::open(std::process::id(), Access::QUERY).unwrap();
        let here = std::env::current_dir().unwrap();
        assert_eq!(h.current_directory().unwrap(), here.to_string_lossy());
        assert!(!h.user().unwrap().is_empty());
        assert!(!h.environment_block().unwrap().is_empty());
    }

    #[test]
    fn launchd_is_critical_and_out_of_reach() {
        let h = ProcessHandle::open(1, Access::QUERY).unwrap();
        assert!(h.is_critical().unwrap());
        if !crate::shell::is_elevated().unwrap() {
            let refused = ProcessHandle::open(1, Access::TERMINATE).unwrap_err();
            assert!(refused.is_access_denied(), "{refused}");
        }
        let missing = ProcessHandle::open(99_999_999, Access::QUERY).unwrap_err();
        assert!(missing.is_invalid_parameter(), "{missing}");
    }

    #[test]
    fn splits_the_argument_block() {
        let mut block = 2u32.to_le_bytes().to_vec();
        block.extend(b"/bin/x\0\0\0\0x\0a b\0HOME=/u\0Q=1\0\0junk\0");
        let (a, e) = split_arguments(&block);
        assert_eq!(a, ["x", "a b"]);
        assert_eq!(e, ["HOME=/u", "Q=1"]);
        assert_eq!(quoted("a b"), "\"a b\"");
        assert_eq!(split_arguments(&[]), (vec![], vec![]));
    }
}
