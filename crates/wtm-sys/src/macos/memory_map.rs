//! A process's address space: each region with its kind, size, protection
//! and, for mapped files, the file. Only this account's processes can be
//! read without root.

use std::time::{Duration, Instant};

use crate::control::ProcessHandle;
use crate::{Result, ffi};

/// Regions walked at most, and the time spent; the map is read while it
/// changes.
const MOST_REGIONS: usize = 200_000;
const BUDGET: Duration = Duration::from_secs(3);

/// What backs an allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum MemoryKind {
    /// An executable or DLL, mapped from its file.
    Image,
    /// A view of a file.
    Mapped,
    /// Shared memory without a file (paging-file backed sections, and the
    /// huge reservation of Control Flow Guard's bitmap).
    Shareable,
    /// The process's own memory: heaps, stacks and everything it allocates.
    #[default]
    Private,
}

/// What the process itself keeps in a private allocation, from the
/// pointers in its PEB and its threads' TEBs and from heap headers. `wow64` marks the 32-bit
/// copies a 32-bit process on 64-bit Windows has besides the native ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Usage {
    /// The process environment block.
    Peb { wow64: bool },
    /// A thread's environment block.
    Teb { tid: u32, wow64: bool },
    /// A thread's stack.
    Stack { tid: u32, wow64: bool },
    /// A heap, or a segment a heap grew by, known by the signature in its
    /// header; `default` is the process's default heap. Low-fragmentation
    /// and large blocks a heap allocates on its own are not named.
    Heap { default: bool, wow64: bool },
}

/// One allocation: the regions reserved together at one base address.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allocation {
    pub base: u64,
    pub kind: MemoryKind,
    /// Address space it spans, committed or not.
    pub reserved: u64,
    /// Of that, backed by memory or the paging file.
    pub committed: u64,
    pub regions: u32,
    /// The protection it was reserved with (`PAGE_*`).
    pub protection: u32,
    /// Some committed region of it may be executed. In private memory this
    /// is what JIT compilers (.NET, JavaScript, Java) produce, and also
    /// what injected code needs.
    pub executable: bool,
    /// The file of an image or mapped view, as a drive path.
    pub name: Option<String>,
    /// What the process keeps in it, in order; empty when unknown.
    pub usage: Vec<Usage>,
}

/// The allocations of a process, in address order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryMap {
    pub allocations: Vec<Allocation>,
    /// The walk or the names stopped at a cap or the time budget.
    pub incomplete: bool,
    /// Heaps, stacks, the PEB and TEBs could not be named: the process
    /// refused this program the right to read its memory.
    pub usage_unread: bool,
}

/// `proc_pidinfo` flavor for a region and the file behind it.
const PROC_PIDREGIONPATHINFO: i32 = 8;
/// `struct proc_regioninfo`, `struct vnode_info` and a path.
const PATH_AT: usize = 96 + 152;
const SIZE: usize = PATH_AT + 1024;

/// What a region's tag (`VM_MEMORY_*`) says it is for.
fn usage(tag: u32) -> Option<Usage> {
    match tag {
        1..=11 => Some(Usage::Heap {
            default: false,
            wow64: false,
        }),
        // Which thread's is not told.
        30 => Some(Usage::Stack {
            tid: 0,
            wow64: false,
        }),
        _ => None,
    }
}

/// `VM_PROT_*` (read 1, write 2, execute 4) as the `PAGE_*` value the views
/// know.
fn page_protection(protection: u32) -> u32 {
    match protection & 7 {
        0 => 0x01,
        1 => 0x02,
        2 | 3 => 0x04,
        4 => 0x10,
        5 => 0x20,
        _ => 0x40,
    }
}

fn region(d: &[u8], page: u64) -> Option<Allocation> {
    const SHARED: std::ops::RangeInclusive<u32> = 4..=6;
    let field = |at| ffi::u32_at(d, at);
    let protection = field(0)?;
    let name = ffi::text(d.get(PATH_AT..)?);
    let executable = protection & 4 != 0;
    let kind = if !name.is_empty() {
        if field(4)? & 4 != 0 {
            MemoryKind::Image
        } else {
            MemoryKind::Mapped
        }
    } else if SHARED.contains(&field(60)?) {
        MemoryKind::Shareable
    } else {
        MemoryKind::Private
    };
    Some(Allocation {
        base: ffi::u64_at(d, 80)?,
        kind,
        reserved: ffi::u64_at(d, 88)?,
        // In memory, and compressed or swapped out.
        committed: (u64::from(field(36)?) + u64::from(field(44)?)) * page,
        regions: 1,
        protection: page_protection(protection),
        executable,
        name: (!name.is_empty()).then_some(name),
        usage: usage(field(32)?).into_iter().collect(),
    })
}

impl ProcessHandle {
    /// The process's regions.
    pub fn memory_map(&self) -> Result<MemoryMap> {
        let deadline = Instant::now() + BUDGET;
        let page = crate::system::page_size();
        let mut map = MemoryMap::default();
        let mut address = 0;
        loop {
            // It answers with the first region at or after the address, and
            // fails past the last one.
            let read = ffi::pid_info_bytes(self.pid(), PROC_PIDREGIONPATHINFO, address, SIZE);
            let d = match read {
                Ok(d) => d,
                Err(e) if map.allocations.is_empty() => return Err(e),
                Err(_) => return Ok(map),
            };
            let Some(a) = region(&d, page).filter(|a| a.reserved > 0 && a.base >= address) else {
                return Ok(map);
            };
            let Some(next) = a.base.checked_add(a.reserved) else {
                return Ok(map);
            };
            address = next;
            map.allocations.push(a);
            if map.allocations.len() >= MOST_REGIONS || Instant::now() > deadline {
                map.incomplete = true;
                return Ok(map);
            }
        }
    }

    /// Heaps and stacks are already named by [`memory_map`](Self::memory_map).
    pub fn name_usage(
        &self,
        _map: &mut MemoryMap,
        _threads: &[u32],
        _deadline: Instant,
    ) -> Result<()> {
        Ok(())
    }
}

/// Whether a `PAGE_*` protection allows execution; the guard, no-cache and
/// write-combine modifiers are ignored.
pub fn is_executable(protect: u32) -> bool {
    protect & 0xF0 != 0
}

/// A `PAGE_*` protection as VMMap abbreviates it ("RW", "RX", "RWX", "WC"
/// for copy-on-write); empty for none (reserved memory reports 0).
pub fn protection_code(protect: u32) -> &'static str {
    match protect & 0xFF {
        0x01 => "NA",
        0x02 => "R",
        0x04 => "RW",
        0x08 => "WC",
        0x10 => "X",
        0x20 => "RX",
        0x40 => "RWX",
        0x80 => "RWXC",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Access;

    #[test]
    fn maps_this_process() {
        let own = ProcessHandle::open(std::process::id(), Access::QUERY).unwrap();
        let map = own.memory_map().unwrap();
        assert!(map.allocations.is_sorted_by(|a, b| a.base < b.base));
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(
            map.allocations
                .iter()
                .any(|a| a.kind == MemoryKind::Image && a.name.as_deref() == Some(exe))
        );
        let heap = |a: &Allocation| a.usage.iter().any(|u| matches!(u, Usage::Heap { .. }));
        assert!(map.allocations.iter().any(heap));
        assert!(map.allocations.iter().any(|a| a.committed > 0));
    }

    #[test]
    fn translates_protection() {
        let codes = [0, 1, 3, 4, 5, 7].map(|p| protection_code(page_protection(p)));
        assert_eq!(codes, ["NA", "R", "RW", "X", "RX", "RWX"]);
    }
}
