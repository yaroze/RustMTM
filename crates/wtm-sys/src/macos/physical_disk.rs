//! Identity of a physical disk: model, bus, SSD or HDD and capacity, from
//! the I/O registry. Nothing on the disk is touched.

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PhysicalDisk {
    pub number: u32,
    /// Vendor and product, such as "Samsung SSD 990 PRO 2TB".
    pub model: String,
    /// `STORAGE_BUS_TYPE` code (17 NVMe, 11 SATA, 7 USB, ...).
    pub bus: u32,
    pub removable: bool,
    /// Solid state (no seek penalty); `None` when the drive does not say.
    pub ssd: Option<bool>,
    /// Capacity in bytes.
    pub size: Option<u64>,
}

impl PhysicalDisk {
    pub fn bus_name(&self) -> Option<&'static str> {
        Some(match self.bus {
            1 => "SCSI",
            2 => "ATAPI",
            3 => "ATA",
            4 => "IEEE 1394",
            5 => "SSA",
            6 => "Fibre Channel",
            7 => "USB",
            8 => "RAID",
            9 => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 => "SD",
            13 => "MMC",
            14 => "Virtual",
            15 => "File-backed virtual",
            16 => "Storage Spaces",
            17 => "NVMe",
            18 => "SCM",
            19 => "UFS",
            _ => return None,
        })
    }
}

/// A drive's temperature and the limits it reports, in degrees Celsius.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiskTemperature {
    pub celsius: f32,
    /// Where the drive starts warning about heat.
    pub warning: Option<f32>,
    /// Where the drive may slow down or stop to protect itself.
    pub critical: Option<f32>,
}

/// The temperature, which only NVMe drives tell, and without their limits.
pub fn temperature(number: u32) -> Result<DiskTemperature, String> {
    let celsius = crate::nvme_health::read(number)?
        .temperature
        .ok_or("The disk has no temperature sensor")?;
    Ok(DiskTemperature {
        celsius: celsius as f32,
        warning: None,
        critical: None,
    })
}

/// The `STORAGE_BUS_TYPE` code for a "Physical Interconnect".
fn bus_code(interconnect: &str) -> u32 {
    match interconnect {
        "SCSI" => 1,
        "ATA" => 3,
        "FireWire" => 4,
        "USB" => 7,
        "SAS" => 10,
        "SATA" => 11,
        "Secure Digital" => 12,
        "Virtual Interface" => 14,
        // Apple's own SSDs speak NVMe over their fabric.
        "PCI" | "PCI-Express" | "Apple Fabric" => 17,
        _ => 0,
    }
}

/// The identity of `/dev/disk{number}`.
pub fn read(number: u32) -> Result<PhysicalDisk, String> {
    let (_, driver) = crate::disk::drivers()
        .into_iter()
        .find(|(n, _)| *n == number)
        .ok_or("The disk is gone")?;
    let device = driver.above("Device Characteristics");
    let device = |key: &str| device.as_ref()?.get(key)?.text();
    let interconnect = driver
        .above("Protocol Characteristics")
        .and_then(|p| p.get("Physical Interconnect")?.text())
        .unwrap_or_default();
    Ok(PhysicalDisk {
        number,
        model: device("Product Name").unwrap_or_default().trim().to_owned(),
        bus: bus_code(&interconnect),
        removable: driver
            .below("Removable")
            .and_then(|v| v.bool())
            .unwrap_or(false),
        ssd: device("Medium Type").map(|m| m == "Solid State"),
        size: driver
            .below("Size")
            .and_then(|v| v.int())
            .and_then(|v| u64::try_from(v).ok()),
    })
}

/// The version of the drive's own software.
pub fn firmware(number: u32) -> Option<String> {
    let (_, driver) = crate::disk::drivers()
        .into_iter()
        .find(|(n, _)| *n == number)?;
    let version = driver
        .above("Device Characteristics")?
        .get("Product Revision Level")?
        .text()?;
    Some(version.trim().to_owned()).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn identifies_the_disks_sampled() {
        for (number, _) in crate::disk::drivers() {
            let d = super::read(number).unwrap();
            assert!(d.size.is_some_and(|s| s > 0), "{d:?}");
        }
        assert!(super::read(4000).is_err());
    }
}
