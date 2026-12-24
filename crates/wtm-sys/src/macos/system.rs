//! System-wide CPU, memory and network counters.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

use crate::{Error, Result, ffi};

/// Cumulative system CPU times in 100 ns units. `kernel` includes `idle`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
    /// Time in deferred procedure calls and interrupt service routines;
    /// zero from [`cpu_times`], which does not report them.
    pub dpc: u64,
    pub interrupt: u64,
    /// Interrupts serviced so far.
    pub interrupts: u64,
}

/// One Mach clock tick (1/100 s) in 100 ns units.
const TICK: u64 = 100_000;

/// All processors together.
pub fn cpu_times() -> Result<CpuTimes> {
    let mut sum = CpuTimes::default();
    for c in per_cpu_times()? {
        sum.idle += c.idle;
        sum.kernel += c.kernel;
        sum.user += c.user;
    }
    Ok(sum)
}

/// Cumulative times of each logical processor.
pub fn per_cpu_times() -> Result<Vec<CpuTimes>> {
    let mut cpus = 0;
    let mut info = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the kernel allocates the array and tells its length.
    let r = unsafe {
        libc::host_processor_info(
            host(),
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut cpus,
            &mut info,
            &mut count,
        )
    };
    if r != 0 || info.is_null() {
        return Err(Error::Nt {
            call: "host_processor_info",
            status: r as u32,
        });
    }
    // SAFETY: `count` integers were written there.
    let ticks: Vec<u32> = unsafe { std::slice::from_raw_parts(info, count as usize) }
        .iter()
        .map(|t| *t as u32)
        .collect();
    // SAFETY: the array was allocated in this task and is not used again.
    unsafe {
        libc::vm_deallocate(
            task(),
            info as libc::vm_address_t,
            count as usize * size_of::<i32>(),
        );
    }
    Ok(ticks
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[user, system, idle, nice]| {
            let idle = u64::from(idle) * TICK;
            CpuTimes {
                idle,
                kernel: u64::from(system) * TICK + idle,
                user: (u64::from(user) + u64::from(nice)) * TICK,
                ..Default::default()
            }
        })
        .collect())
}

/// The host port, asked for once: each call adds a reference.
#[allow(deprecated)]
fn host() -> libc::mach_port_t {
    use std::sync::OnceLock;
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // SAFETY: takes no arguments.
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

#[allow(deprecated)]
fn task() -> libc::mach_port_t {
    // SAFETY: reads a port name set before `main`.
    unsafe { libc::mach_task_self() }
}

/// Bytes received and sent so far by the physical network adapters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetCounters {
    pub received: u64,
    pub sent: u64,
}

/// A physical network adapter that is up.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetAdapter {
    pub luid: u64,
    /// The interface's name, such as "Wi-Fi" or "Ethernet".
    pub alias: String,
    /// The hardware, such as "Intel(R) Wi-Fi 6E AX211 160MHz".
    pub description: String,
    /// IANA interface type: 6 Ethernet, 71 Wi-Fi, 243 and 244 mobile.
    pub if_type: u32,
    /// Link speed in bits per second, of the faster direction.
    pub link_speed: u64,
    pub counters: NetCounters,
}

/// Most adapters reported; more are ignored.
const MAX_ADAPTERS: usize = 32;

/// `RTM_IFINFO2` and the interface flags.
const RTM_IFINFO2: u8 = 0x12;
const IFF_UP: i32 = 0x1;
const IFF_RUNNING: i32 = 0x40;

/// Every physical adapter that is up, with its counters. Adapters come
/// and go and keep their counts meanwhile, so traffic must be taken per
/// adapter (by LUID, here the interface index), never as the difference of
/// two totals.
pub fn net_adapters() -> Result<Vec<NetAdapter>> {
    let mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let bytes = ffi::sysctl_bytes("net.route.iflist2", &mib)?;
    let mut out = Vec::new();
    let mut rest = &bytes[..];
    while let Some(len) = ffi::u16_at(rest, 0).map(usize::from) {
        if len < 4 || len > rest.len() || out.len() >= MAX_ADAPTERS {
            break;
        }
        let (message, next) = rest.split_at(len);
        rest = next;
        if message[3] != RTM_IFINFO2 || len < size_of::<libc::if_msghdr2>() {
            continue;
        }
        // SAFETY: long enough (checked), plain integers, read unaligned.
        let m: libc::if_msghdr2 = unsafe { std::ptr::read_unaligned(message.as_ptr().cast()) };
        let flags = m.ifm_flags;
        if flags & (IFF_UP | IFF_RUNNING) != IFF_UP | IFF_RUNNING {
            continue;
        }
        let index = u32::from(m.ifm_index);
        let Some(device) = interface_name(index) else {
            continue;
        };
        let Some(port) = hardware_port(&device) else {
            continue;
        };
        let data = m.ifm_data;
        // Unused ports (Thunderbolt bridges' members) are up but idle.
        let counters = NetCounters {
            received: data.ifi_ibytes,
            sent: data.ifi_obytes,
        };
        if counters == NetCounters::default() {
            continue;
        }
        out.push(NetAdapter {
            luid: u64::from(index),
            if_type: if port == "Wi-Fi" { 71 } else { 6 },
            alias: port,
            description: device,
            link_speed: data.ifi_baudrate,
            counters,
        });
    }
    Ok(out)
}

pub(crate) fn interface_name(index: u32) -> Option<String> {
    let mut buf = [0u8; libc::IF_NAMESIZE];
    // SAFETY: room for the longest interface name.
    let p = unsafe { libc::if_indextoname(index, buf.as_mut_ptr().cast()) };
    (!p.is_null()).then(|| ffi::text(&buf))
}

/// The hardware port behind a device ("en0" is "Wi-Fi"); `None` for
/// virtual interfaces. The list is read again when a device is not on it,
/// such as an adapter just plugged in.
fn hardware_port(device: &str) -> Option<String> {
    static PORTS: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let mut ports = PORTS.lock().unwrap_or_else(PoisonError::into_inner);
    let ports = ports.get_or_insert_default();
    if !ports.contains_key(device) {
        for (device, port) in read_hardware_ports() {
            ports.insert(device, Some(port));
        }
    }
    ports.entry(device.to_owned()).or_default().clone()
}

fn read_hardware_ports() -> Vec<(String, String)> {
    Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|out| parse_hardware_ports(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

fn parse_hardware_ports(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut port = None;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("Hardware Port: ") {
            port = Some(name.trim().to_owned());
        } else if let Some(device) = line.strip_prefix("Device: ")
            && let Some(port) = port.take()
        {
            out.push((device.trim().to_owned(), port));
        }
    }
    out
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryStatus {
    pub load_percent: u32,
    pub total_phys: u64,
    pub avail_phys: u64,
    pub commit_limit: u64,
    pub commit_avail: u64,
}

/// The kernel's page counts.
pub(crate) fn vm_statistics() -> Result<libc::vm_statistics64> {
    let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = (size_of::<libc::vm_statistics64>() / size_of::<i32>()) as u32;
    // SAFETY: room for `count` integers; older systems write fewer.
    let r = unsafe {
        libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if r != 0 {
        return Err(Error::Nt {
            call: "host_statistics64",
            status: r as u32,
        });
    }
    // SAFETY: zeroed integers, partly overwritten.
    Ok(unsafe { stats.assume_init() })
}

pub(crate) fn page_size() -> u64 {
    // SAFETY: takes no pointers.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64
}

/// (total, used) swap in bytes.
fn swap() -> (u64, u64) {
    let b = ffi::sysctl_named("vm.swapusage").unwrap_or_default();
    // struct xsw_usage: total, available, used.
    (
        ffi::u64_at(&b, 0).unwrap_or(0),
        ffi::u64_at(&b, 16).unwrap_or(0),
    )
}

/// Memory in use is counted as Activity Monitor does: app memory, wired and
/// compressed. What is left, cached files included, is available.
pub fn memory_status() -> Result<MemoryStatus> {
    let total = ffi::sysctl_u64("hw.memsize").ok_or_else(|| Error::last("hw.memsize"))?;
    let v = vm_statistics()?;
    let app = u64::from(v.internal_page_count).saturating_sub(u64::from(v.purgeable_count));
    let used = (app + u64::from(v.wire_count) + u64::from(v.compressor_page_count))
        .saturating_mul(page_size())
        .min(total);
    let (swap_total, swap_used) = swap();
    let limit = total + swap_total;
    Ok(MemoryStatus {
        load_percent: (used * 100 / total.max(1)) as u32,
        total_phys: total,
        avail_phys: total - used,
        commit_limit: limit,
        commit_avail: limit.saturating_sub(used + swap_used),
    })
}

pub fn logical_cpu_count() -> u32 {
    ffi::sysctl_u64("hw.logicalcpu").unwrap_or(1).max(1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_advance() {
        let a = cpu_times().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let b = cpu_times().unwrap();
        assert!(b.kernel + b.user > a.kernel + a.user);
        assert_eq!(per_cpu_times().unwrap().len() as u32, logical_cpu_count());
    }

    #[test]
    fn memory_is_plausible() {
        let m = memory_status().unwrap();
        assert!(m.total_phys >= 1 << 30);
        assert!(m.avail_phys > 0 && m.avail_phys < m.total_phys);
        assert!(m.commit_limit >= m.total_phys);
    }

    #[test]
    fn reads_hardware_ports() {
        let text = "\nHardware Port: Wi-Fi\nDevice: en0\nEthernet Address: a\n\nHardware Port: USB LAN\nDevice: en7\n";
        assert_eq!(
            parse_hardware_ports(text),
            [
                ("en0".to_owned(), "Wi-Fi".to_owned()),
                ("en7".to_owned(), "USB LAN".to_owned())
            ]
        );
        for a in net_adapters().unwrap() {
            assert!(!a.alias.is_empty());
        }
    }
}
