//! The battery, disks and network adapters as macOS reports them, without
//! administrator rights. What a Mac does not tell is left out, and serial
//! numbers are never read.

use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{Device, Field, Metric, Report, TIME_LEFT, TIME_TO_FULL};
use wtm_sys::nvme_health::Health;
use wtm_sys::physical_disk::PhysicalDisk;
use wtm_sys::power::{BatteryDetails, BatteryStatus};

/// What Apple shows for the battery's health under System Settings.
#[derive(Debug, Clone, Default, PartialEq)]
struct Condition {
    /// "Normal" or "Service Recommended".
    condition: Option<String>,
    maximum_capacity: Option<f64>,
}

/// macOS works these out over days, so they are asked for this seldom.
const CONDITION_EVERY: Duration = Duration::from_secs(30 * 60);

/// Everything; `fresh` also asks again for what is otherwise remembered.
pub(super) fn collect(fresh: bool) -> Report {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut devices = Vec::new();
    if let Some(status) = wtm_sys::power::battery() {
        let details = wtm_sys::power::battery_details().unwrap_or_default();
        devices.push(battery(at, &status, &details, &condition(fresh)));
    }
    for number in wtm_sys::disk::numbers() {
        if let Ok(d) = wtm_sys::physical_disk::read(number) {
            devices.push(disk(
                at,
                &d,
                wtm_sys::physical_disk::firmware(number),
                wtm_sys::nvme_health::read(number).ok().as_ref(),
            ));
        }
    }
    let mut warnings = Vec::new();
    match wtm_sys::system::net_adapters() {
        Ok(adapters) => devices.extend(adapters.iter().map(|a| {
            network(
                at,
                a,
                wtm_sys::net_info::link_active(&a.description).unwrap_or(true),
            )
        })),
        Err(e) => warnings.push(e.to_string()),
    }
    Report { devices, warnings }
}

fn field(name: &str, value: impl Into<String>) -> Field {
    Field {
        name: name.into(),
        value: value.into(),
    }
}

fn metric(id: &str, name: &str, unit: &str, value: Option<f64>) -> Option<Metric> {
    Some(Metric {
        id: id.into(),
        name: name.into(),
        unit: unit.into(),
        value: Some(value.filter(|v| v.is_finite())?),
        ceiling: (unit == "%").then_some(100.0),
        counter: false,
    })
}

fn battery(at: u64, status: &BatteryStatus, d: &BatteryDetails, condition: &Condition) -> Device {
    let on_ac = status.on_ac.unwrap_or(false);
    let state = if status.charging {
        "Charging"
    } else if d.fully_charged && on_ac {
        "Fully charged"
    } else if on_ac {
        "Not charging"
    } else {
        "Discharging"
    };
    let fields = [
        status
            .on_ac
            .map(|ac| field("Power source", if ac { "Power adapter" } else { "Battery" })),
        status.on_ac.map(|_| field("Status", state)),
        d.minutes_to_full
            .filter(|_| status.charging)
            .map(|m| field(TIME_TO_FULL, (m * 60).to_string())),
        status.seconds_left.map(|s| field(TIME_LEFT, s.to_string())),
        condition
            .condition
            .clone()
            .map(|c| field("Battery condition", c)),
        d.cycles.map(|c| field("Cycles", c.to_string())),
        d.design
            .map(|c| field("Design capacity", format!("{c} mAh"))),
        d.full
            .map(|c| field("Full charge measured by the battery", format!("{c} mAh"))),
    ];
    let metrics = [
        metric("charge", "Charge", "%", status.percent.map(f64::from)),
        metric(
            "health",
            "Maximum capacity",
            "%",
            condition.maximum_capacity,
        ),
        metric("temperature", "Temperature", "C", d.celsius),
        metric("voltage", "Voltage", "V", d.volts),
        metric("current", "Battery current", "mA", d.milliamps),
        metric(
            "power",
            "Charge / discharge",
            "W",
            d.volts.zip(d.milliamps).map(|(v, a)| v * a / 1000.0),
        ),
    ];
    Device {
        id: "battery:internal".into(),
        kind: "Battery".into(),
        name: "Internal battery".into(),
        at,
        fields: fields.into_iter().flatten().collect(),
        metrics: metrics.into_iter().flatten().collect(),
        warning: String::new(),
    }
}

fn disk(at: u64, d: &PhysicalDisk, firmware: Option<String>, health: Option<&Health>) -> Device {
    let mut fields = vec![field("Disk number", d.number.to_string())];
    if !d.model.is_empty() {
        fields.push(field("Model", &d.model));
    }
    if let Some(size) = d.size {
        fields.push(field("Capacity (bytes)", size.to_string()));
    }
    fields.extend(d.bus_name().map(|bus| field("Connection type", bus)));
    fields.extend(
        d.ssd
            .map(|ssd| field("Type", if ssd { "SSD" } else { "HDD" })),
    );
    fields.extend(firmware.map(|v| field("Firmware version", v)));
    let mut metrics = Vec::new();
    if let Some(h) = health {
        fields.push(field(
            "SMART status",
            if h.critical == 0 {
                "Verified"
            } else {
                "Failing"
            },
        ));
        for (name, value) in [
            ("Data read units (512000 bytes)", h.read_units),
            ("Data written units (512000 bytes)", h.written_units),
            ("NVMe power cycles", h.power_cycles),
            ("NVMe power-on hours", h.hours),
            ("Unsafe shutdowns", h.unsafe_shutdowns),
            ("Media errors", h.media_errors),
        ] {
            fields.push(field(name, value.to_string()));
        }
        metrics.extend(metric(
            "nvme-remaining",
            "NVMe remaining endurance",
            "%",
            Some(f64::from(100u8.saturating_sub(h.used))),
        ));
        metrics.extend(metric(
            "nvme-spare",
            "NVMe available spare",
            "%",
            h.spare.map(f64::from),
        ));
        metrics.extend(metric(
            "nvme-temperature",
            "NVMe temperature",
            "C",
            h.temperature,
        ));
    }
    Device {
        id: format!("disk:{}", d.number),
        kind: "Disk".into(),
        name: if d.model.is_empty() {
            format!("disk{}", d.number)
        } else {
            d.model.clone()
        },
        at,
        fields,
        metrics,
        warning: String::new(),
    }
}

fn network(at: u64, a: &wtm_sys::system::NetAdapter, active: bool) -> Device {
    let mut fields = vec![
        field("Interface", &a.description),
        field(
            "Connection type",
            if a.if_type == 71 { "Wi-Fi" } else { "Ethernet" },
        ),
        field("Status", if active { "Connected" } else { "Disconnected" }),
    ];
    if active && a.link_speed > 0 {
        fields.push(field("Link speed", speed(a.link_speed)));
    }
    Device {
        id: format!("network:{}", a.description),
        kind: "Network".into(),
        name: a.alias.clone(),
        at,
        fields,
        metrics: Vec::new(),
        warning: String::new(),
    }
}

/// "2.5 Gbps", "866 Mbps".
fn speed(bits: u64) -> String {
    let (value, unit) = if bits >= 1_000_000_000 {
        (bits as f64 / 1e9, "Gbps")
    } else {
        (bits as f64 / 1e6, "Mbps")
    };
    let text = format!("{value:.1}");
    format!("{} {unit}", text.trim_end_matches(".0"))
}

fn condition(fresh: bool) -> Condition {
    static LAST: Mutex<Option<(Instant, Condition)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, condition)) = &*last
        && !fresh
        && at.elapsed() < CONDITION_EVERY
    {
        return condition.clone();
    }
    let condition = profile().map(|v| read_condition(&v)).unwrap_or_default();
    *last = Some((Instant::now(), condition.clone()));
    condition
}

/// macOS tells its battery health to no other program than this one.
fn profile() -> Option<serde_json::Value> {
    let mut child = Command::new("/usr/sbin/system_profiler")
        .args(["-json", "SPPowerDataType"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    // Its few kilobytes fit in the pipe, so it ends without being read.
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !ended {
        return None;
    }
    serde_json::from_reader(child.stdout.take()?).ok()
}

fn read_condition(report: &serde_json::Value) -> Condition {
    let Some(health) = report["SPPowerDataType"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|s| s.get("sppower_battery_health_info"))
    else {
        return Condition::default();
    };
    Condition {
        condition: health["sppower_battery_health"].as_str().map(|c| match c {
            "Good" => "Normal".to_owned(),
            "Fair" | "Poor" | "Check Battery" => "Service Recommended".to_owned(),
            other => other.to_owned(),
        }),
        maximum_capacity: health["sppower_battery_health_maximum_capacity"]
            .as_str()
            .and_then(|p| p.trim_end_matches('%').trim().parse().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(d: &'a Device, name: &str) -> Option<&'a str> {
        d.fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_str())
    }

    fn reading(d: &Device, id: &str) -> Option<f64> {
        d.metrics.iter().find(|m| m.id == id)?.value
    }

    #[test]
    fn the_battery_shows_apples_figures_and_labels_the_measured_one() {
        let condition = read_condition(&serde_json::json!({ "SPPowerDataType": [
            { "_name": "spbattery_information",
              "sppower_battery_health_info": {
                "sppower_battery_cycle_count": 400,
                "sppower_battery_health": "Good",
                "sppower_battery_health_maximum_capacity": "83%" } },
            { "_name": "sppower_information" }
        ]}));
        let d = battery(
            1,
            &BatteryStatus {
                percent: Some(62),
                on_ac: Some(true),
                charging: true,
                ..Default::default()
            },
            &BatteryDetails {
                charging: true,
                minutes_to_full: Some(122),
                cycles: Some(400),
                volts: Some(12.0),
                milliamps: Some(500.0),
                design: Some(5100),
                full: Some(4000),
                ..Default::default()
            },
            &condition,
        );
        assert_eq!(reading(&d, "charge"), Some(62.0));
        // Not 4000 / 5100, which is 78 %.
        assert_eq!(reading(&d, "health"), Some(83.0));
        assert_eq!(reading(&d, "power"), Some(6.0));
        assert_eq!(value(&d, "Battery condition"), Some("Normal"));
        assert_eq!(value(&d, "Power source"), Some("Power adapter"));
        assert_eq!(value(&d, "Status"), Some("Charging"));
        assert_eq!(value(&d, TIME_TO_FULL), Some("7320"));
        assert_eq!(
            value(&d, "Full charge measured by the battery"),
            Some("4000 mAh")
        );
        assert_eq!(value(&d, TIME_LEFT), None);
        assert_eq!(reading(&d, "temperature"), None);
        assert!(d.metrics.iter().all(|m| m.value.is_some()));
    }

    #[test]
    fn a_battery_in_use_shows_the_time_left() {
        let d = battery(
            1,
            &BatteryStatus {
                percent: Some(40),
                on_ac: Some(false),
                seconds_left: Some(5400),
                ..Default::default()
            },
            &BatteryDetails::default(),
            &Condition::default(),
        );
        assert_eq!(value(&d, "Status"), Some("Discharging"));
        assert_eq!(value(&d, "Power source"), Some("Battery"));
        assert_eq!(value(&d, TIME_LEFT), Some("5400"));
        assert_eq!(d.metrics.len(), 1, "only the charge is known");
        assert_eq!(d.fields.len(), 3);
    }

    #[test]
    fn a_mac_without_a_battery_has_no_condition() {
        let report = serde_json::json!({ "SPPowerDataType": [
            { "_name": "sppower_information" }
        ]});
        assert_eq!(read_condition(&report), Condition::default());
        let service = serde_json::json!({ "SPPowerDataType": [
            { "sppower_battery_health_info": { "sppower_battery_health": "Poor" } }
        ]});
        let c = read_condition(&service);
        assert_eq!(c.condition.as_deref(), Some("Service Recommended"));
        assert_eq!(c.maximum_capacity, None);
    }

    #[test]
    fn a_disk_shows_its_health_log_only_when_it_has_one() {
        let disk_of = |health: Option<&Health>| {
            disk(
                1,
                &PhysicalDisk {
                    number: 0,
                    model: "Example SSD".into(),
                    bus: 17,
                    removable: false,
                    ssd: Some(true),
                    size: Some(500_000_000_000),
                },
                Some("1.0".into()),
                health,
            )
        };
        let mut health = Health {
            critical: 0,
            temperature: None,
            spare: Some(100),
            used: 8,
            read_units: 10,
            written_units: 20,
            power_cycles: 30,
            hours: 40,
            unsafe_shutdowns: 5,
            media_errors: 0,
        };
        let d = disk_of(Some(&health));
        assert_eq!(value(&d, "SMART status"), Some("Verified"));
        assert_eq!(reading(&d, "nvme-remaining"), Some(92.0));
        assert_eq!(reading(&d, "nvme-temperature"), None);
        assert_eq!(value(&d, "Unsafe shutdowns"), Some("5"));
        health.critical = 4;
        let failing = disk_of(Some(&health));
        assert_eq!(value(&failing, "SMART status"), Some("Failing"));
        let plain = disk_of(None);
        assert_eq!(value(&plain, "SMART status"), None);
        assert!(plain.metrics.is_empty());
        assert_eq!(plain.fields.len(), 6);
    }

    #[test]
    fn network_adapters_show_their_link() {
        let adapter = wtm_sys::system::NetAdapter {
            alias: "Example LAN".into(),
            description: "en7".into(),
            if_type: 6,
            link_speed: 2_500_000_000,
            ..Default::default()
        };
        let d = network(1, &adapter, true);
        assert_eq!(value(&d, "Connection type"), Some("Ethernet"));
        assert_eq!(value(&d, "Link speed"), Some("2.5 Gbps"));
        let d = network(1, &adapter, false);
        assert_eq!(value(&d, "Status"), Some("Disconnected"));
        assert_eq!(value(&d, "Link speed"), None);
        assert_eq!(speed(1_000_000_000), "1 Gbps");
        assert_eq!(speed(866_700_000), "866.7 Mbps");
    }

    #[test]
    fn this_macs_devices_are_complete_and_carry_no_serial_number() {
        let report = super::super::collect(false).unwrap();
        for d in &report.devices {
            assert!(d.metrics.iter().all(|m| m.value.is_some()), "{d:?}");
            assert!(d.fields.iter().all(|f| !f.value.trim().is_empty()), "{d:?}");
            assert!(
                !d.fields
                    .iter()
                    .any(|f| f.name.to_ascii_lowercase().contains("serial"))
            );
        }
    }
}
