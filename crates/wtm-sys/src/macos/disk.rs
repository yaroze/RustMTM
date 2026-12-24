//! Activity of each physical disk from the block storage drivers' own
//! statistics (what `iostat` reads).

use std::collections::HashMap;
use std::time::Instant;

use crate::Result;
use crate::ffi::{IoObject, io_services};

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiskUsage {
    /// Instance name: disk number and drive letters, e.g. `0 C: D:`.
    pub name: String,
    /// Share of the time the disk was busy, 0..=100.
    pub active_percent: f32,
    pub read_rate: f64,
    pub write_rate: f64,
    /// Average time one transfer took, in milliseconds.
    #[serde(default)]
    pub response_ms: f32,
    /// Average number of requests waiting or in service.
    #[serde(default)]
    pub queue_length: f32,
}

impl DiskUsage {
    /// The disk number at the start of the instance name.
    pub fn number(&self) -> Option<u32> {
        self.name.split_whitespace().next()?.parse().ok()
    }

    /// The drive letters in the instance name, e.g. `["C:", "D:"]`.
    pub fn letters(&self) -> impl Iterator<Item = &str> {
        self.name.split_whitespace().skip(1)
    }
}

/// A driver's running totals; times are in nanoseconds.
#[derive(Debug, Clone, Copy, Default)]
struct Totals {
    read: u64,
    written: u64,
    operations: u64,
    time: u64,
}

pub struct DiskSampler {
    previous: HashMap<u32, Totals>,
    at: Instant,
}

impl std::fmt::Debug for DiskSampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DiskSampler")
    }
}

/// The physical disks, by number (`disk0` is 0). Mounted disk images have
/// a driver too, but no hardware.
pub(crate) fn drivers() -> Vec<(u32, IoObject)> {
    let mut out: Vec<(u32, IoObject)> = io_services(c"IOBlockStorageDriver")
        .into_iter()
        .filter_map(|d| {
            let name = d.below("BSD Name")?.text()?;
            let number = name.strip_prefix("disk")?.parse().ok()?;
            let image = d
                .above("Protocol Characteristics")
                .and_then(|p| p.get("Physical Interconnect")?.text())
                .is_some_and(|bus| bus == "Virtual Interface");
            (!image).then_some((number, d))
        })
        .collect();
    out.sort_by_key(|(n, _)| *n);
    out
}

/// The numbers of the physical disks.
pub fn numbers() -> Vec<u32> {
    drivers().into_iter().map(|(n, _)| n).collect()
}

fn totals(driver: &IoObject) -> Option<Totals> {
    let stats = driver.property("Statistics")?;
    let of = |key: &str| {
        stats
            .get(key)
            .and_then(|v| v.int())
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(0)
    };
    Some(Totals {
        read: of("Bytes (Read)"),
        written: of("Bytes (Write)"),
        operations: of("Operations (Read)") + of("Operations (Write)"),
        time: of("Total Time (Read)") + of("Total Time (Write)"),
    })
}

/// The use between two readings `seconds` apart. Requests overlap, so the
/// time they took together also tells how many were in flight.
fn usage(number: u32, before: Totals, now: Totals, seconds: f64) -> DiskUsage {
    let mut d = DiskUsage {
        name: number.to_string(),
        ..Default::default()
    };
    if seconds <= 0.0 {
        return d;
    }
    let busy = now.time.saturating_sub(before.time) as f64 / 1e9;
    let operations = now.operations.saturating_sub(before.operations) as f64;
    d.read_rate = now.read.saturating_sub(before.read) as f64 / seconds;
    d.write_rate = now.written.saturating_sub(before.written) as f64 / seconds;
    d.active_percent = (busy / seconds * 100.0).clamp(0.0, 100.0) as f32;
    d.queue_length = (busy / seconds).clamp(0.0, 1e6) as f32;
    if operations > 0.0 {
        d.response_ms = (busy * 1000.0 / operations).clamp(0.0, 1e7) as f32;
    }
    d
}

impl DiskSampler {
    pub fn new() -> Result<Self> {
        let mut s = Self {
            previous: HashMap::new(),
            at: Instant::now(),
        };
        s.sample()?;
        Ok(s)
    }

    /// One entry per physical disk, by disk number.
    pub fn sample(&mut self) -> Result<Vec<DiskUsage>> {
        let now = Instant::now();
        let seconds = (now - self.at).as_secs_f64();
        let mut current = HashMap::new();
        let mut out = Vec::new();
        for (number, driver) in drivers() {
            let Some(t) = totals(&driver) else { continue };
            // A disk just attached shows no traffic yet.
            let before = self.previous.get(&number).copied().unwrap_or(t);
            out.push(usage(number, before, t, seconds));
            current.insert(number, t);
        }
        self.previous = current;
        self.at = now;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_between_readings() {
        let before = Totals::default();
        let now = Totals {
            read: 2000,
            written: 1000,
            operations: 10,
            time: 500_000_000,
        };
        let d = usage(3, before, now, 2.0);
        assert_eq!(d.number(), Some(3));
        assert_eq!((d.read_rate, d.write_rate), (1000.0, 500.0));
        assert_eq!((d.active_percent, d.response_ms), (25.0, 50.0));
    }

    #[test]
    fn samples_this_mac() {
        DiskSampler::new().unwrap().sample().unwrap();
    }
}
