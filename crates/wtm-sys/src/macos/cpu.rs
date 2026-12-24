//! Processor topology: performance and efficiency cores from
//! `hw.perflevel*`. A higher efficiency class is a faster core, as on Windows.

use crate::{Result, ffi};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalCpu {
    pub id: u32,
    pub group: u16,
    pub index: u8,
    pub core: u8,
    pub efficiency_class: u8,
    pub parked: bool,
    pub reserved_elsewhere: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topology {
    pub cpus: Vec<LogicalCpu>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreSelection {
    Performance,
    Efficient,
    LowPower,
    All,
}

impl CoreSelection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Performance => "P-cores",
            Self::Efficient => "E-cores",
            Self::LowPower => "LP-E cores",
            Self::All => "All available cores",
        }
    }
}

impl Topology {
    pub fn classes(&self) -> Vec<u8> {
        let mut classes: Vec<_> = self.cpus.iter().map(|c| c.efficiency_class).collect();
        classes.sort_unstable();
        classes.dedup();
        classes
    }

    pub fn hybrid(&self) -> bool {
        self.classes().len() > 1
    }

    pub fn groups(&self) -> Vec<u16> {
        let mut groups: Vec<_> = self.cpus.iter().map(|c| c.group).collect();
        groups.sort_unstable();
        groups.dedup();
        groups
    }

    pub fn tier(&self, class: u8) -> String {
        let classes = self.classes();
        if classes.len() < 2 {
            return "Uniform".into();
        }
        if classes.len() > 3 {
            return format!("Class {class}");
        }
        if Some(&class) == classes.last() {
            "P".into()
        } else if classes.len() == 3 && Some(&class) == classes.first() {
            "LP-E".into()
        } else {
            "E".into()
        }
    }

    pub fn mask(
        &self,
        selection: CoreSelection,
        group: u16,
        allowed: u64,
    ) -> std::result::Result<u64, String> {
        let classes = self.classes();
        let class = match selection {
            CoreSelection::All => None,
            _ if classes.len() < 2 => {
                return Err("macOS reports one CPU class; P/E selection is unavailable".into());
            }
            CoreSelection::Performance => classes.last().copied(),
            CoreSelection::Efficient if classes.len() <= 3 => Some(classes[classes.len() - 2]),
            CoreSelection::LowPower if classes.len() == 3 => classes.first().copied(),
            _ => return Err("This topology has no unambiguous matching core tier".into()),
        };
        let mask = self
            .cpus
            .iter()
            .filter(|c| {
                c.group == group
                    && c.index < 64
                    && !c.reserved_elsewhere
                    && class.is_none_or(|v| v == c.efficiency_class)
            })
            .fold(0u64, |mask, c| mask | (1u64 << c.index))
            & allowed;
        if mask == 0 {
            Err("No matching available processors in the process's processor group".into())
        } else {
            Ok(mask)
        }
    }
}

/// The processors kept free for RustMTM while the machine is overloaded, and
/// the CPU Set IDs everything else is confined to meanwhile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RescueSplit {
    pub reserved: Vec<u32>,
    pub others: Vec<u32>,
    /// Group-relative logical processor numbers of `reserved`, for messages.
    pub reserved_indices: Vec<u8>,
}

impl Topology {
    /// Picks the last physical core of the fastest tier in group 0 (all of
    /// its SMT siblings on machines with at least 8 logical processors, one
    /// logical processor otherwise). Parking is transient, so parked
    /// processors count as usable. `None` when fewer than two processors are
    /// usable, since nothing could be left for everyone else.
    pub fn rescue_split(&self) -> Option<RescueSplit> {
        let usable: Vec<_> = self.cpus.iter().filter(|c| !c.reserved_elsewhere).collect();
        if usable.len() < 2 {
            return None;
        }
        let fastest = usable.iter().map(|c| c.efficiency_class).max()?;
        let pick = usable
            .iter()
            .filter(|c| c.group == 0 && c.efficiency_class == fastest)
            .max_by_key(|c| c.index)?;
        let whole_core = usable.len() >= 8;
        let (reserved, others): (Vec<&&LogicalCpu>, Vec<_>) = usable.iter().partition(|c| {
            c.group == pick.group
                && if whole_core {
                    c.core == pick.core
                } else {
                    c.index == pick.index
                }
        });
        if others.is_empty() {
            return None;
        }
        Some(RescueSplit {
            reserved: reserved.iter().map(|c| c.id).collect(),
            others: others.iter().map(|c| c.id).collect(),
            reserved_indices: reserved.iter().map(|c| c.index).collect(),
        })
    }
}

pub fn topology() -> Result<Topology> {
    let logical = crate::system::logical_cpu_count();
    let levels = ffi::sysctl_u64("hw.nperflevels").unwrap_or(1).clamp(1, 8) as u32;
    // (logical, physical) of each level; level 0 is the fastest.
    let counts: Vec<(u32, u32)> = (0..levels)
        .map(|l| {
            let of = |kind: &str| {
                ffi::sysctl_u64(&format!("hw.perflevel{l}.{kind}")).unwrap_or(0) as u32
            };
            (of("logicalcpu"), of("physicalcpu"))
        })
        .collect();
    Ok(layout(&counts, logical))
}

/// Processors are numbered from the slowest level up, as Apple silicon does.
fn layout(levels: &[(u32, u32)], logical: u32) -> Topology {
    let whole = [(
        logical,
        ffi::sysctl_u64("hw.physicalcpu").unwrap_or(u64::from(logical)) as u32,
    )];
    let levels = if levels.iter().map(|l| l.0).sum::<u32>() == logical {
        levels
    } else {
        &whole
    };
    let mut cpus = Vec::new();
    let mut first_core = 0;
    for (class, (logical, physical)) in levels.iter().rev().enumerate() {
        let threads = (logical / (*physical).max(1)).max(1);
        for i in 0..*logical {
            let id = cpus.len() as u32;
            cpus.push(LogicalCpu {
                id,
                group: 0,
                index: id as u8,
                core: (first_core + i / threads) as u8,
                efficiency_class: class as u8,
                parked: false,
                reserved_elsewhere: false,
            });
        }
        first_core += logical / threads;
    }
    Topology { cpus }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn efficiency_cores_come_first() {
        let t = layout(&[(8, 8), (2, 2)], 10);
        assert_eq!(t.cpus.len(), 10);
        assert_eq!(t.cpus[1].efficiency_class, 0);
        assert_eq!(t.cpus[2].efficiency_class, 1);
        assert_eq!((t.tier(0), t.tier(1)), ("E".into(), "P".into()));
    }

    #[test]
    fn covers_this_mac() {
        let t = topology().unwrap();
        assert_eq!(t.cpus.len() as u32, crate::system::logical_cpu_count());
    }
}
