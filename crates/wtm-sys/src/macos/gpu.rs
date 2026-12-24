//! GPU load and memory from the graphics drivers' statistics in the I/O
//! registry: the same source Activity Monitor uses, no root needed.

use std::collections::HashMap;
use std::time::Instant;

use crate::Result;
use crate::ffi::{IoObject, io_services};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuUsage {
    /// Busiest engine type (3D, copy, video, ...) for this process, 0..=100.
    pub percent: f32,
    /// Dedicated GPU memory in bytes.
    pub dedicated_bytes: u64,
    /// Shared (system) memory the GPU uses for this process, in bytes.
    pub shared_bytes: u64,
    /// The busiest engine while it is in use: the GPU's LUID (as
    /// [`GpuAdapterUsage::luid`]) and the engine type, such as "3D".
    pub engine: Option<(String, String)>,
}

#[derive(Debug, Default, Clone)]
pub struct GpuSample {
    pub per_process: HashMap<u32, GpuUsage>,
    /// Busiest engine type across all processes, 0..=100.
    pub total_percent: f32,
    /// Load of every engine type (3D, Copy, VideoDecode, ...), by name.
    pub engines: Vec<(String, f32)>,
    /// Each GPU's own load and memory, ordered by LUID.
    pub adapters: Vec<GpuAdapterUsage>,
}

/// The load and memory use of one GPU, as Task Manager shows per GPU.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GpuAdapterUsage {
    /// `{high:08x}_{low:08x}`, the same text as [`Adapter::luid`].
    pub luid: String,
    /// Busiest engine type of this GPU, 0..=100.
    pub percent: f32,
    /// Load of each engine type of this GPU, by name.
    pub engines: Vec<(String, f32)>,
    /// Dedicated (on-board) and shared (system) memory in use, in bytes;
    /// `None` without the "GPU Adapter Memory" counters.
    pub dedicated_used: Option<u64>,
    pub shared_used: Option<u64>,
}

/// Most GPUs reported; more are ignored.
const MAX_ADAPTERS: usize = 16;

pub struct GpuSampler {
    /// GPU time each client process had used, in nanoseconds.
    previous: HashMap<(String, u32), u64>,
    at: Instant,
}

impl std::fmt::Debug for GpuSampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GpuSampler")
    }
}

fn accelerators() -> Vec<IoObject> {
    let mut gpus = io_services(c"IOAccelerator");
    gpus.truncate(MAX_ADAPTERS);
    gpus
}

/// A registry entry's ID in the form of a LUID.
fn luid_text(id: u64) -> String {
    format!("{:08x}_{:08x}", id >> 32, id & 0xffff_ffff)
}

/// `pid 123, WindowServer` -> 123.
fn creator_pid(text: &str) -> Option<u32> {
    text.strip_prefix("pid ")?
        .split(',')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// GPU time of each process with a connection to the driver.
fn client_times(gpu: &IoObject) -> HashMap<u32, u64> {
    let mut out: HashMap<u32, u64> = HashMap::new();
    for client in gpu.children() {
        let Some(pid) = client
            .property("IOUserClientCreator")
            .and_then(|c| creator_pid(&c.text()?))
        else {
            continue;
        };
        let used: i64 = client
            .property("AppUsage")
            .map(|u| {
                u.items()
                    .iter()
                    .filter_map(|i| i.get("accumulatedGPUTime")?.int())
                    .sum()
            })
            .unwrap_or(0);
        *out.entry(pid).or_default() += u64::try_from(used).unwrap_or(0);
    }
    out
}

impl GpuSampler {
    /// Fails without a graphics driver, as in some virtual machines.
    pub fn new() -> Result<Self> {
        if accelerators().is_empty() {
            return Err(crate::unsupported());
        }
        let mut s = Self {
            previous: HashMap::new(),
            at: Instant::now(),
        };
        s.sample()?;
        Ok(s)
    }

    pub fn sample(&mut self) -> Result<GpuSample> {
        let now = Instant::now();
        let elapsed = (now - self.at).as_nanos() as f64;
        let mut out = GpuSample::default();
        let mut current = HashMap::new();
        for gpu in accelerators() {
            let luid = luid_text(gpu.id());
            let stats = gpu.property("PerformanceStatistics");
            let stat = |key: &str| stats.as_ref()?.get(key)?.int();
            let engines: Vec<(String, f32)> = [
                ("Device Utilization %", "3D"),
                ("Renderer Utilization %", "Renderer"),
                ("Tiler Utilization %", "Tiler"),
            ]
            .into_iter()
            .filter_map(|(key, name)| Some((name.to_owned(), stat(key)?.clamp(0, 100) as f32)))
            .collect();
            let percent = engines.first().map_or(0.0, |e| e.1);
            let bytes = |key| stat(key).and_then(|v| u64::try_from(v).ok());
            out.total_percent = out.total_percent.max(percent);
            for (name, load) in &engines {
                match out.engines.iter_mut().find(|(n, _)| n == name) {
                    Some(e) => e.1 = e.1.max(*load),
                    None => out.engines.push((name.clone(), *load)),
                }
            }
            for (pid, used) in client_times(&gpu) {
                let key = (luid.clone(), pid);
                if let Some(before) = self.previous.get(&key)
                    && elapsed > 0.0
                {
                    let share = used.saturating_sub(*before) as f64 / elapsed * 100.0;
                    let usage = out.per_process.entry(pid).or_default();
                    let share = share.clamp(0.0, 100.0) as f32;
                    if share > usage.percent {
                        usage.percent = share;
                        usage.engine = Some((luid.clone(), "3D".into()));
                    }
                }
                current.insert(key, used);
            }
            out.adapters.push(GpuAdapterUsage {
                luid,
                percent,
                engines,
                // Only discrete GPUs have memory of their own.
                dedicated_used: bytes("vramUsedBytes"),
                shared_used: bytes("In use system memory"),
            });
        }
        out.engines.sort_by(|a, b| a.0.cmp(&b.0));
        out.adapters.sort_by(|a, b| a.luid.cmp(&b.luid));
        self.previous = current;
        self.at = now;
        Ok(out)
    }
}

/// A physical adapter's session LUID and DXGI identity. Re-enumerate after hotplug.
#[derive(Debug, Clone)]
pub struct Adapter {
    pub luid: String,
    pub name: String,
    pub dedicated_bytes: u64,
    pub shared_bytes: u64,
    /// PCI vendor and device IDs, matching the driver's hardware ID.
    pub vendor_id: u32,
    pub device_id: u32,
    /// The LUID as one number, as DirectX records it in the registry.
    pub luid_value: u64,
}

pub fn adapters() -> Result<Vec<Adapter>> {
    Ok(accelerators()
        .iter()
        .map(|gpu| {
            let id = gpu.id();
            let vram = gpu
                .above("VRAM,totalMB")
                .and_then(|v| v.int())
                .and_then(|mb| u64::try_from(mb).ok())
                .unwrap_or(0);
            Adapter {
                luid: luid_text(id),
                name: gpu
                    .above("model")
                    .and_then(|m| m.text())
                    .or_else(|| crate::ffi::sysctl_text("machdep.cpu.brand_string"))
                    .unwrap_or_else(|| "GPU".into()),
                dedicated_bytes: vram << 20,
                shared_bytes: crate::ffi::sysctl_u64("hw.memsize").unwrap_or(0),
                vendor_id: 0x106b,
                device_id: 0,
                luid_value: id,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_creator() {
        assert_eq!(creator_pid("pid 412, WindowServer"), Some(412));
        assert_eq!(creator_pid("WindowServer"), None);
    }

    #[test]
    fn samples_this_mac() {
        // Virtual machines may have no graphics driver.
        let Ok(mut s) = GpuSampler::new() else { return };
        let sample = s.sample().unwrap();
        assert_eq!(sample.adapters.len(), adapters().unwrap().len());
        assert!((0.0..=100.0).contains(&sample.total_percent));
    }
}
