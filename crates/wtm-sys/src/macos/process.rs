//! System-wide process enumeration.
//!
//! The process table (`KERN_PROC_ALL`) lists everyone's processes, but the
//! kernel gives the CPU time and memory of another account's only to root.
//! `ps` is set-user-ID root and Apple's own, so without root those figures
//! come from it, as they would in a terminal.

use std::collections::HashMap;
use std::process::{Command, Stdio};

use crate::ffi::{self, u32_at, u64_at};
use crate::{Error, Result};
/// One process as reported by the kernel. Times are in 100 ns units.
#[derive(Debug, Clone)]
pub struct RawProcess {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    /// FILETIME (100 ns intervals since 1601-01-01 UTC). Zero for the idle process.
    pub create_time: i64,
    pub user_time: u64,
    pub kernel_time: u64,
    pub cycle_time: u64,
    pub base_priority: i32,
    pub session_id: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub working_set: u64,
    pub private_working_set: u64,
    /// Private committed bytes.
    pub private_bytes: u64,
    pub virtual_size: u64,
    pub page_faults: u32,
    pub peak_working_set: u64,
    /// Paged and non-paged kernel pool charged to the process.
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_other_bytes: u64,
    /// I/O operations since the process started: reads, writes, and other
    /// operations (neither, such as device control).
    pub io_reads: u64,
    pub io_writes: u64,
    pub io_other: u64,
    /// Every thread is suspended (e.g. by `NtSuspendProcess`).
    pub suspended: bool,
}

/// One thread as the system snapshot reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThreadInfo {
    pub tid: u32,
    /// `KTHREAD_STATE`; 5 is Waiting.
    pub state: u32,
    /// `KWAIT_REASON` while waiting.
    pub wait_reason: u32,
    pub context_switches: u32,
    /// FILETIME of the thread's creation; with `tid` it identifies the
    /// thread across ID reuse.
    pub create_time: i64,
    /// Processor time in 100 ns units.
    pub kernel_time: u64,
    pub user_time: u64,
    pub priority: i32,
    pub base_priority: i32,
    /// Where the kernel started the thread; for user threads this is the
    /// same loader thunk in every thread.
    pub start_address: u64,
}

impl ThreadInfo {
    /// Waiting on something that may lead to another thread or process,
    /// rather than sleeping, suspended or idle in a thread pool.
    pub fn blocked(&self) -> bool {
        // DelayExecution, Suspended, WrDelayExecution, WrSuspended, WrQueue.
        const IDLE: [u32; 5] = [4, 5, 11, 12, 15];
        self.state == 5 && !IDLE.contains(&self.wait_reason)
    }

    /// Waiting because it was suspended (Suspended or WrSuspended).
    pub fn suspended(&self) -> bool {
        self.state == 5 && matches!(self.wait_reason, 5 | 12)
    }
}

/// `kinfo_proc`, as XNU's `sys/sysctl.h` lays it out for 64-bit programs.
const KINFO_SIZE: usize = 648;
const KINFO_START_SECONDS: usize = 0;
const KINFO_START_MICROS: usize = 8;
const KINFO_STATE: usize = 36;
const KINFO_PID: usize = 40;
const KINFO_NICE: usize = 242;
const KINFO_NAME: std::ops::Range<usize> = 243..260;
const KINFO_UID: usize = 420;
const KINFO_PARENT: usize = 560;

/// `p_stat` values.
const STATE_STOPPED: u8 = 4;
const STATE_ZOMBIE: u8 = 5;

const PROC_PIDTASKALLINFO: i32 = 2;
/// Thread IDs, and a thread by its ID (`sys/proc_info.h`).
const PROC_PIDTHREADID64INFO: i32 = 15;
const PROC_PIDLISTTHREADIDS: i32 = 28;
const MOST_THREADS: usize = 65_536;

/// What the process table says about a process, whoever owns it.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub pid: u32,
    pub parent: u32,
    pub uid: u32,
    pub nice: i8,
    pub create_time: i64,
    pub stopped: bool,
    pub zombie: bool,
    /// The first 16 bytes of its name.
    pub short_name: String,
}

fn entry(d: &[u8]) -> Option<Entry> {
    let seconds = u64_at(d, KINFO_START_SECONDS)? as i64;
    let micros = i64::from(u32_at(d, KINFO_START_MICROS)?);
    let state = *d.get(KINFO_STATE)?;
    Some(Entry {
        pid: u32_at(d, KINFO_PID)?,
        parent: u32_at(d, KINFO_PARENT)?,
        uid: u32_at(d, KINFO_UID)?,
        nice: *d.get(KINFO_NICE)? as i8,
        create_time: if seconds == 0 {
            0
        } else {
            seconds * 10_000_000 + micros * 10 + ffi::FILETIME_UNIX_OFFSET
        },
        stopped: state == STATE_STOPPED,
        zombie: state == STATE_ZOMBIE,
        short_name: ffi::text(d.get(KINFO_NAME)?),
    })
}

pub(crate) fn table() -> Result<Vec<Entry>> {
    let mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL, 0];
    let bytes = ffi::sysctl_bytes("kern.proc.all", &mib)?;
    Ok(bytes
        .as_chunks::<KINFO_SIZE>()
        .0
        .iter()
        .filter_map(|d| entry(d))
        .collect())
}

/// The process table's entry of one process.
pub(crate) fn lookup(pid: u32) -> Result<Entry> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        pid as i32,
    ];
    let bytes = ffi::sysctl_bytes("kern.proc.pid", &mib)?;
    bytes
        .get(..KINFO_SIZE)
        .and_then(entry)
        .filter(|e| e.pid == pid)
        .ok_or_else(|| Error::errno("kern.proc.pid", libc::ESRCH))
}

/// A nice value on the scale of Windows' base priorities, which the rest of
/// the program shows and compares.
pub(crate) fn base_priority(nice: i32) -> i32 {
    match nice {
        ..=-20 => 24,
        -19..=-10 => 13,
        -9..=-1 => 10,
        0 => 8,
        1..=14 => 6,
        _ => 4,
    }
}

/// What `ps` reports of a process this program may not read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Foreign {
    resident: u64,
    /// 100 ns units.
    user: u64,
    kernel: u64,
}

/// `[[days-]hours:]minutes:seconds.hundredths` in 100 ns units.
fn ps_time(text: &str) -> Option<u64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let (whole, hundredths) = match clock.split_once(['.', ',']) {
        Some((whole, h)) => (whole, h.parse::<u64>().ok()?),
        None => (clock, 0),
    };
    let mut seconds = 0u64;
    for part in whole.split(':') {
        seconds = seconds
            .checked_mul(60)?
            .checked_add(part.parse::<u64>().ok()?)?;
    }
    let seconds = seconds.checked_add(days.checked_mul(86_400)?)?;
    seconds
        .checked_mul(10_000_000)?
        .checked_add(hundredths * 100_000)
}

/// A line of `ps -axo pid=,rss=,utime=,time=`.
fn ps_line(line: &str) -> Option<(u32, Foreign)> {
    let mut words = line.split_whitespace();
    let pid = words.next()?.parse().ok()?;
    let resident = words.next()?.parse::<u64>().ok()? * 1024;
    let user = ps_time(words.next()?)?;
    let all = ps_time(words.next()?)?;
    Some((
        pid,
        Foreign {
            resident,
            user,
            kernel: all.saturating_sub(user),
        },
    ))
}

fn foreign() -> HashMap<u32, Foreign> {
    Command::new("/bin/ps")
        .args(["-axo", "pid=,rss=,utime=,time="])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(ps_line)
                .collect()
        })
        .unwrap_or_default()
}

/// Takes process snapshots, keeping the names it has looked up.
#[derive(Debug, Default)]
pub struct ProcessSnapshotter {
    /// Full names by PID and creation time.
    names: HashMap<(u32, i64), String>,
}

impl ProcessSnapshotter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&mut self) -> Result<Vec<RawProcess>> {
        let entries = table()?;
        let mut names = HashMap::with_capacity(entries.len());
        let mut out = Vec::with_capacity(entries.len());
        let mut unread = Vec::new();
        for e in &entries {
            let key = (e.pid, e.create_time);
            let name = self.names.remove(&key).unwrap_or_else(|| name_of(e));
            names.insert(key, name.clone());
            let (process, read) = raw(e, name);
            if !read && !e.zombie {
                unread.push(out.len());
            }
            out.push(process);
        }
        self.names = names;
        if !unread.is_empty() {
            let foreign = foreign();
            for i in unread {
                let p: &mut RawProcess = &mut out[i];
                if let Some(f) = foreign.get(&p.pid) {
                    p.user_time = f.user;
                    p.kernel_time = f.kernel;
                    p.working_set = f.resident;
                    p.private_working_set = f.resident;
                    p.private_bytes = f.resident;
                    p.peak_working_set = f.resident;
                }
            }
        }
        Ok(out)
    }

    /// Like [`snapshot`](Self::snapshot), but converts (and names) only the
    /// processes `keep` accepts, given each one's PID and creation time.
    /// Polling for new processes this way skips the rest unconverted.
    pub fn snapshot_where(
        &mut self,
        mut keep: impl FnMut(u32, i64) -> bool,
    ) -> Result<Vec<RawProcess>> {
        Ok(table()?
            .iter()
            .filter(|e| keep(e.pid, e.create_time))
            .map(|e| raw(e, name_of(e)).0)
            .collect())
    }

    /// The threads of `pid`. Empty when the process is gone; an error for
    /// another account's process without root.
    pub fn threads(&mut self, pid: u32) -> Result<Vec<ThreadInfo>> {
        self.threads_of(pid, 0)
    }

    /// The threads of `pid` if it is still the process created at
    /// `create_time` (0 skips that check); empty when it is gone or its ID
    /// now belongs to another process.
    pub fn threads_of(&mut self, pid: u32, create_time: i64) -> Result<Vec<ThreadInfo>> {
        let Ok(e) = lookup(pid) else {
            return Ok(Vec::new());
        };
        if create_time != 0 && e.create_time != create_time {
            return Ok(Vec::new());
        }
        let ids: Vec<u64> = match ffi::pid_list(pid, PROC_PIDLISTTHREADIDS, 64, MOST_THREADS) {
            Ok(ids) => ids,
            Err(e) if e.is_invalid_parameter() => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(ids
            .into_iter()
            .filter_map(|id| {
                let t: libc::proc_threadinfo =
                    ffi::pid_info(pid, PROC_PIDTHREADID64INFO, id).ok()?;
                let (state, wait_reason) = thread_state(t.pth_run_state, e.stopped);
                Some(ThreadInfo {
                    // IDs count up from boot and stay far below 32 bits.
                    tid: id as u32,
                    state,
                    wait_reason,
                    kernel_time: t.pth_system_time / 100,
                    user_time: t.pth_user_time / 100,
                    priority: t.pth_curpri,
                    base_priority: t.pth_priority,
                    ..Default::default()
                })
            })
            .collect())
    }
}

/// The `KTHREAD_STATE` and `KWAIT_REASON` nearest to a Mach `TH_STATE_*`:
/// running, stopped, waiting, uninterruptible, halted.
fn thread_state(state: i32, process_stopped: bool) -> (u32, u32) {
    match state {
        _ if process_stopped => (5, 5),
        1 => (2, 0),
        2 => (5, 5),
        3 => (5, 6),
        4 => (5, 0),
        5 => (4, 0),
        _ => (0, 0),
    }
}

/// The program's file name; the process table cuts it to 16 bytes.
fn name_of(e: &Entry) -> String {
    if e.pid == 0 {
        return "kernel_task".into();
    }
    ffi::pid_path(e.pid)
        .ok()
        .and_then(|p| p.rsplit('/').next().map(str::to_owned))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| e.short_name.clone())
}

/// The process and whether its counters could be read.
fn raw(e: &Entry, name: String) -> (RawProcess, bool) {
    let mut p = RawProcess {
        pid: e.pid,
        parent_pid: e.parent,
        name,
        create_time: e.create_time,
        user_time: 0,
        kernel_time: 0,
        cycle_time: 0,
        base_priority: base_priority(i32::from(e.nice)),
        session_id: e.uid,
        thread_count: 0,
        handle_count: 0,
        working_set: 0,
        private_working_set: 0,
        private_bytes: 0,
        virtual_size: 0,
        page_faults: 0,
        peak_working_set: 0,
        paged_pool: 0,
        nonpaged_pool: 0,
        io_read_bytes: 0,
        io_write_bytes: 0,
        io_other_bytes: 0,
        io_reads: 0,
        io_writes: 0,
        io_other: 0,
        suspended: e.stopped,
    };
    let Ok(all) = ffi::pid_info::<libc::proc_taskallinfo>(e.pid, PROC_PIDTASKALLINFO, 0) else {
        return (p, false);
    };
    let t = &all.ptinfo;
    p.user_time = ffi::mach_to_100ns(t.pti_total_user);
    p.kernel_time = ffi::mach_to_100ns(t.pti_total_system);
    p.thread_count = t.pti_threadnum.max(0) as u32;
    p.handle_count = all.pbsd.pbi_nfiles;
    p.working_set = t.pti_resident_size;
    p.private_working_set = t.pti_resident_size;
    p.private_bytes = t.pti_resident_size;
    p.peak_working_set = t.pti_resident_size;
    p.virtual_size = t.pti_virtual_size;
    p.page_faults = t.pti_faults as u32;
    if let Some(r) = ffi::rusage(e.pid) {
        // The footprint is what Activity Monitor's Memory column shows.
        p.private_working_set = r.ri_phys_footprint;
        p.private_bytes = r.ri_phys_footprint;
        // Resident pages shared with others are not in the footprint.
        p.peak_working_set = r.ri_lifetime_max_phys_footprint.max(p.working_set);
        p.nonpaged_pool = r.ri_wired_size;
        p.cycle_time = r.ri_cycles;
        p.io_read_bytes = r.ri_diskio_bytesread;
        p.io_write_bytes = r.ri_diskio_byteswritten;
    }
    (p, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_this_process_with_its_counters() {
        let all = ProcessSnapshotter::new().snapshot().unwrap();
        let me = all.iter().find(|p| p.pid == std::process::id()).unwrap();
        // SAFETY: takes no arguments and cannot fail.
        assert_eq!(me.parent_pid, unsafe { libc::getppid() } as u32);
        assert!(me.working_set > 1 << 20, "{me:?}");
        assert!(me.thread_count >= 1);
        assert!(me.create_time > ffi::FILETIME_UNIX_OFFSET);
        assert!(!me.suspended);
        assert_eq!(lookup(me.pid).unwrap().create_time, me.create_time);
    }

    #[test]
    fn other_accounts_processes_have_memory_and_time() {
        let all = ProcessSnapshotter::new().snapshot().unwrap();
        let launchd = all.iter().find(|p| p.pid == 1).unwrap();
        assert_eq!(launchd.name, "launchd");
        assert!(launchd.working_set > 0);
        assert!(launchd.user_time + launchd.kernel_time > 0);
    }

    #[test]
    fn lists_own_threads() {
        let me = std::process::id();
        let threads = ProcessSnapshotter::new().threads(me).unwrap();
        assert!(
            threads
                .iter()
                .any(|t| t.tid == crate::threads::current_thread_id())
        );
        assert!(threads.iter().all(|t| !t.suspended()));
        assert!(
            ProcessSnapshotter::new()
                .threads_of(me, 1)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reads_ps() {
        assert_eq!(ps_time("0:01.50"), Some(15_000_000));
        assert_eq!(ps_time("61:00.00"), Some(3660 * 10_000_000));
        assert_eq!(ps_time("1-02:00:00"), Some(93_600 * 10_000_000));
        assert_eq!(ps_time("x"), None);
        let (pid, f) = ps_line("  88  2048   0:01.00   0:03.00").unwrap();
        assert_eq!((pid, f.resident), (88, 2 << 20));
        assert_eq!((f.user, f.kernel), (10_000_000, 20_000_000));
    }
}
