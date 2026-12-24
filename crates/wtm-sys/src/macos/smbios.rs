//! The memory modules, as System Information lists them.

use crate::Result;

/// One memory slot. An empty slot has a `size` of 0.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryModule {
    /// Installed size in bytes; 0 for an empty slot.
    pub size: u64,
    /// SMBIOS form factor code (9 DIMM, 13 SODIMM, ...).
    pub form_factor: u8,
    /// SMBIOS memory type code (26 DDR4, 34 DDR5, ...).
    pub memory_type: u8,
    /// Rated and configured speed in MT/s.
    pub speed: Option<u32>,
    pub configured_speed: Option<u32>,
    /// The slot's label on the board, such as "DIMM A1".
    pub locator: String,
    /// The bank or channel, such as "P0 CHANNEL A": boards that name the
    /// slots of each channel alike tell them apart by it.
    pub bank: String,
    pub manufacturer: String,
    pub part_number: String,
}

impl MemoryModule {
    pub fn form_factor_name(&self) -> Option<&'static str> {
        Some(match self.form_factor {
            0x03 => "SIMM",
            0x05 => "Chip",
            0x06 => "DIP",
            0x08 => "Proprietary card",
            0x09 => "DIMM",
            0x0A => "TSOP",
            0x0B => "Row of chips",
            0x0C => "RIMM",
            0x0D => "SODIMM",
            0x0E => "SRIMM",
            0x0F => "FB-DIMM",
            0x10 => "Die",
            0x11 => "CAMM",
            _ => return None,
        })
    }

    pub fn type_name(&self) -> Option<&'static str> {
        Some(match self.memory_type {
            0x12 => "DDR",
            0x13 => "DDR2",
            0x18 => "DDR3",
            0x1A => "DDR4",
            0x1B => "LPDDR",
            0x1C => "LPDDR2",
            0x1D => "LPDDR3",
            0x1E => "LPDDR4",
            0x1F => "Logical non-volatile",
            0x20 => "HBM",
            0x21 => "HBM2",
            0x22 => "DDR5",
            0x23 => "LPDDR5",
            0x24 => "HBM3",
            _ => return None,
        })
    }
}

/// The memory of this Mac. Apple silicon has no slots: there is one entry
/// for what is on the chip's package.
pub fn memory_modules() -> Result<Vec<MemoryModule>> {
    let output = std::process::Command::new("/usr/sbin/system_profiler")
        .arg("SPMemoryDataType")
        .output()
        .map_err(|source| crate::Error::Os {
            call: "system_profiler",
            source,
        })?;
    Ok(parse(&String::from_utf8_lossy(&output.stdout)))
}

fn parse(text: &str) -> Vec<MemoryModule> {
    let mut out: Vec<MemoryModule> = Vec::new();
    // The title of the slot being read, for Intel Macs.
    let mut title = "";
    for line in text.lines().map(str::trim) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            title = key;
            continue;
        }
        if matches!(key, "Memory" | "Size") {
            let (bank, locator) = title.rsplit_once('/').unwrap_or(("", title));
            // "Memory" titles the whole section.
            let on_package = key == "Memory";
            out.push(MemoryModule {
                size: size(value),
                form_factor: if on_package { 0 } else { 0x0D },
                locator: if on_package { "" } else { locator }.to_owned(),
                bank: bank.to_owned(),
                ..Default::default()
            });
            continue;
        }
        let Some(m) = out.last_mut().filter(|m| m.size > 0) else {
            continue;
        };
        match key {
            "Type" => {
                m.memory_type = match value {
                    "DDR3" => 0x18,
                    "DDR4" => 0x1A,
                    "LPDDR3" => 0x1D,
                    "LPDDR4" | "LPDDR4X" => 0x1E,
                    "DDR5" => 0x22,
                    "LPDDR5" | "LPDDR5X" => 0x23,
                    _ => 0,
                }
            }
            "Speed" => {
                m.speed = value.split(' ').next().and_then(|s| s.parse().ok());
                m.configured_speed = m.speed;
            }
            "Manufacturer" => m.manufacturer = value.to_owned(),
            "Part Number" => m.part_number = value.to_owned(),
            _ => {}
        }
    }
    out
}

/// "16 GB" in bytes; 0 for "Empty".
fn size(text: &str) -> u64 {
    let (number, unit) = text.split_once(' ').unwrap_or((text, ""));
    let shift = match unit {
        "MB" => 20,
        "GB" => 30,
        "TB" => 40,
        _ => return 0,
    };
    number.parse::<u64>().map_or(0, |n| n << shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_kinds_of_mac() {
        let apple =
            "Memory:\n\n      Memory: 36 GB\n      Type: LPDDR5\n      Manufacturer: Hynix\n";
        let m = parse(apple);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].size, m[0].type_name()), (36 << 30, Some("LPDDR5")));
        let intel = "Memory:\n\n    Memory Slots:\n\n      ECC: Disabled\n\n        BANK 0/ChannelA-DIMM0:\n\n          Size: 8 GB\n          Type: DDR4\n          Speed: 2667 MHz\n          Part Number: X1\n\n        BANK 2/ChannelB-DIMM0:\n\n          Size: Empty\n          Type: Empty\n";
        let m = parse(intel);
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].locator.as_str(), m[0].speed),
            ("ChannelA-DIMM0", Some(2667))
        );
        assert_eq!((m[1].size, m[1].bank.as_str()), (0, "BANK 2"));
    }
}
