//! Where physical memory goes: wired, compressed, cached and free pages.

use crate::Result;
use crate::system::{page_size, vm_statistics};

/// A breakdown of physical memory, in bytes. Page lists are `None` when the
/// "Memory" performance counters are unavailable (disabled or corrupt).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Composition {
    /// Memory Windows can use.
    pub total: u64,
    pub available: u64,
    /// Memory installed in the Mac, from the firmware tables.
    pub installed: Option<u64>,
    /// Kernel memory that can be paged out, and that must stay in RAM.
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    /// Changed pages that must be written to disk before reuse.
    pub modified: Option<u64>,
    /// Cached pages that are ready to be reused at once.
    pub standby: Option<u64>,
    /// Pages holding nothing.
    pub free: Option<u64>,
}

impl Composition {
    pub fn in_use(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// Installed memory that Windows cannot use: firmware, integrated
    /// graphics and devices keep it.
    pub fn hardware_reserved(&self) -> Option<u64> {
        self.installed
            .filter(|installed| *installed >= self.total)
            .map(|installed| installed - self.total)
    }

    /// Standby and modified pages: memory that holds cached data.
    pub fn cached(&self) -> Option<u64> {
        Some(self.standby?.saturating_add(self.modified?))
    }
}

/// The current breakdown. Wired memory stands in for the non-paged pool;
/// cached files and purgeable pages are the standby list.
pub fn composition() -> Result<Composition> {
    let status = crate::system::memory_status()?;
    let v = vm_statistics()?;
    let pages = |n: u32| u64::from(n) * page_size();
    Ok(Composition {
        total: status.total_phys,
        available: status.avail_phys,
        installed: Some(status.total_phys),
        paged_pool: 0,
        nonpaged_pool: pages(v.wire_count),
        // macOS writes changed file pages back without a list of its own.
        modified: Some(0),
        standby: Some(pages(v.external_page_count) + pages(v.purgeable_count)),
        free: Some(pages(v.free_count.saturating_sub(v.speculative_count))),
    })
}
