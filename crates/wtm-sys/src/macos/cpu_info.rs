//! What Activity Monitor and About This Mac say about the processor: the
//! model, cores, caches and virtualization. macOS offers no unprivileged
//! source for the current clock speed or the scheduler's activity.

use crate::ffi;

/// Facts about the processors that do not change while Windows runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CpuInfo {
    /// Model name, such as "13th Gen Intel(R) Core(TM) i7-1365U".
    pub name: Option<String>,
    /// Base (nominal) speed in MHz, as the firmware reports it.
    pub base_mhz: Option<u32>,
    pub layout: Layout,
    /// Virtualization is enabled in the firmware; `None` when unknown.
    pub virtualization: Option<bool>,
}

/// Packages, cores and caches, from `GetLogicalProcessorInformationEx`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    /// Total size of all caches of each level, in bytes (as Task Manager).
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
}

/// Scheduler activity over the time since the previous call on this thread.
/// A value is `None` until it has two samples or when its counter is
/// missing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Activity {
    /// The speed the processors run at now, in MHz (above the base speed
    /// with turbo).
    pub current_mhz: Option<f64>,
    pub context_switches: Option<f64>,
    pub system_calls: Option<f64>,
    /// Threads ready to run but waiting for a processor.
    pub queue_length: Option<f64>,
}

/// Each logical processor's current speed: not offered by macOS.
pub fn core_mhz() -> Vec<f64> {
    Vec::new()
}

pub fn activity() -> Activity {
    Activity::default()
}

/// The processor facts. They do not change, so call it once and keep the
/// result.
pub fn info() -> CpuInfo {
    let number = |name: &str| ffi::sysctl_u64(name).unwrap_or(0);
    let levels = number("hw.nperflevels").min(8);
    let mut layout = Layout {
        sockets: number("hw.packages").max(1) as u32,
        cores: number("hw.physicalcpu") as u32,
        logical: number("hw.logicalcpu") as u32,
        l3: number("hw.l3cachesize"),
        ..Default::default()
    };
    if levels == 0 {
        let cores = u64::from(layout.cores);
        layout.l1 = (number("hw.l1icachesize") + number("hw.l1dcachesize")) * cores;
        layout.l2 = number("hw.l2cachesize") * cores;
    }
    for l in 0..levels {
        let of = |kind: &str| number(&format!("hw.perflevel{l}.{kind}"));
        let cores = of("physicalcpu");
        layout.l1 += (of("l1icachesize") + of("l1dcachesize")) * cores;
        // Shared by the cores of a cluster.
        layout.l2 += of("l2cachesize") * (cores / of("cpusperl2").max(1)).max(1);
    }
    CpuInfo {
        name: ffi::sysctl_text("machdep.cpu.brand_string"),
        base_mhz: ffi::sysctl_u64("hw.cpufrequency").map(|hz| (hz / 1_000_000) as u32),
        layout,
        virtualization: ffi::sysctl_u64("kern.hv_support").map(|v| v != 0),
    }
}

/// Time since macOS started, including sleep.
pub fn uptime() -> std::time::Duration {
    let started = ffi::sysctl_named("kern.boottime").and_then(|b| ffi::u64_at(&b, 0));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    started.map_or(std::time::Duration::ZERO, |s| {
        now.saturating_sub(std::time::Duration::from_secs(s))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_this_mac() {
        let i = info();
        assert!(i.name.is_some());
        assert!(i.layout.cores >= 1 && i.layout.logical >= i.layout.cores);
        assert!(i.layout.l1 > 0 && i.layout.l2 > 0, "{i:?}");
        assert!(uptime() > std::time::Duration::from_secs(1));
    }
}
