//! The battery and keeping the Mac awake. macOS has no power plans.

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::{Result, ffi};

/// The battery as Windows reports it; each value `None` when unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryStatus {
    /// Charge, 0..=100.
    pub percent: Option<u8>,
    /// Plugged in.
    pub on_ac: Option<bool>,
    pub charging: bool,
    /// Time left on battery, in seconds.
    pub seconds_left: Option<u32>,
    pub saver: bool,
}

/// The Mac's battery, if it has one.
pub fn battery() -> Option<BatteryStatus> {
    let info = ffi::power_sources().into_iter().find(|s| {
        s.get("Type")
            .and_then(|t| t.text())
            .is_some_and(|t| t == "InternalBattery")
    })?;
    let int = |key: &str| info.get(key).and_then(|v| v.int());
    let state = info.get("Power Source State").and_then(|v| v.text());
    let on_ac = state.map(|s| s == "AC Power");
    let percent = int("Current Capacity")
        .zip(int("Max Capacity").filter(|m| *m > 0))
        .map(|(now, max)| (now * 100 / max).clamp(0, 100) as u8);
    Some(BatteryStatus {
        percent,
        on_ac,
        charging: info
            .get("Is Charging")
            .and_then(|v| v.bool())
            .unwrap_or(false),
        // -1 while macOS still estimates; meaningless when plugged in.
        seconds_left: int("Time to Empty")
            .filter(|m| on_ac == Some(false) && *m > 0)
            .and_then(|m| u32::try_from(m * 60).ok()),
        saver: objc2_foundation::NSProcessInfo::processInfo().isLowPowerModeEnabled(),
    })
}

/// What the battery's own electronics report; each value `None` when unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BatteryDetails {
    pub charging: bool,
    pub fully_charged: bool,
    /// Time to a full charge, in minutes.
    pub minutes_to_full: Option<u32>,
    pub cycles: Option<u32>,
    pub volts: Option<f64>,
    /// Into the battery; negative while it is used.
    pub milliamps: Option<f64>,
    /// Capacity when new, in mAh.
    pub design: Option<u32>,
    /// Capacity of a full charge now, in mAh, as measured: it moves from day
    /// to day, and macOS smooths it for its "Maximum Capacity".
    pub full: Option<u32>,
    pub celsius: Option<f64>,
}

/// The details of the Mac's battery, if it has one.
pub fn battery_details() -> Option<BatteryDetails> {
    let battery = ffi::io_services(c"AppleSmartBattery").into_iter().next()?;
    let mut d = details(|key| battery.property(key))?;
    if d.celsius.is_none() {
        // Newer systems leave it to the SMC: TB0T and the like, per cell.
        let cells = crate::smc::temperatures(|k| k.starts_with(b"TB") && k[3] == b'T');
        d.celsius = cells.into_iter().map(|(_, t)| t).reduce(f64::max);
    }
    Some(d)
}

fn details(property: impl Fn(&str) -> Option<ffi::Cf>) -> Option<BatteryDetails> {
    if property("BatteryInstalled").and_then(|v| v.bool()) == Some(false) {
        return None;
    }
    let data = property("BatteryData");
    let int = |key: &str| {
        property(key)
            .and_then(|v| v.int())
            .or_else(|| data.as_ref()?.get(key)?.int())
    };
    let positive = |key: &str| {
        int(key)
            .filter(|v| *v > 0)
            .and_then(|v| u32::try_from(v).ok())
    };
    let flag = |key: &str| property(key).and_then(|v| v.bool()).unwrap_or(false);
    let charging = flag("IsCharging");
    Some(BatteryDetails {
        charging,
        fully_charged: flag("FullyCharged"),
        // 65535 while macOS still estimates.
        minutes_to_full: positive("AvgTimeToFull")
            .or_else(|| positive("TimeRemaining"))
            .filter(|m| charging && *m < 65_535),
        cycles: int("CycleCount").and_then(|v| u32::try_from(v).ok()),
        volts: positive("Voltage").map(|mv| f64::from(mv) / 1000.0),
        milliamps: int("Amperage").map(|v| v as f64),
        design: positive("DesignCapacity"),
        // On Intel "MaxCapacity" is in mAh; on Apple silicon it is 100 %.
        full: positive("AppleRawMaxCapacity")
            .or_else(|| positive("MaxCapacity").filter(|v| *v > 100)),
        celsius: positive("Temperature").map(|v| f64::from(v) / 100.0),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerSource {
    Ac,
    Dc,
}

impl PowerSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ac => "Plugged in",
            Self::Dc => "Battery",
        }
    }
}

pub fn active_scheme() -> Result<String> {
    Err(crate::unsupported())
}

pub fn read_frequency(_plan: &str, _class: u8, _source: PowerSource) -> Result<u32> {
    Err(crate::unsupported())
}

pub fn write_frequency(_plan: &str, _class: u8, _source: PowerSource, _value: u32) -> Result<()> {
    Err(crate::unsupported())
}

/// Windows' High performance plan; no plan here ever matches it.
pub const HIGH_PERFORMANCE: &str = "8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C";

pub fn plans() -> Result<Vec<(String, String)>> {
    Ok(Vec::new())
}

/// What a [`PowerRequest`] keeps awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Awake {
    /// The computer does not go to sleep by itself.
    System,
    /// Nor does the screen turn off.
    Display,
}

impl Awake {
    fn assertion(self) -> &'static str {
        match self {
            Self::System => "PreventUserIdleSystemSleep",
            Self::Display => "PreventUserIdleDisplaySleep",
        }
    }
}

/// Power assertions with a reason that `pmset -g assertions` shows. Nothing
/// is kept awake until [`set`](Self::set); dropping it, or the process
/// ending, gives everything up.
#[derive(Debug)]
pub struct PowerRequest {
    reason: String,
    held: Mutex<Vec<(Awake, u32)>>,
}

impl PowerRequest {
    pub fn new(reason: &str) -> Result<Self> {
        Ok(Self {
            reason: reason.to_owned(),
            held: Mutex::default(),
        })
    }

    pub fn set(&self, awake: Awake) -> Result<()> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if !held.iter().any(|(a, _)| *a == awake) {
            held.push((awake, ffi::hold_awake(awake.assertion(), &self.reason)?));
        }
        Ok(())
    }

    pub fn clear(&self, awake: Awake) -> Result<()> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|&(a, id)| {
            if a == awake {
                ffi::release_awake(id);
            }
            a != awake
        });
        Ok(())
    }
}

impl Drop for PowerRequest {
    fn drop(&mut self) {
        for (_, id) in self
            .held
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            ffi::release_awake(id);
        }
    }
}

pub fn set_active_scheme(_plan: &str) -> Result<()> {
    Err(crate::unsupported())
}

pub fn refresh_scheme(_plan: &str) -> Result<()> {
    Err(crate::unsupported())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_awake_once_and_lets_go() {
        let request = PowerRequest::new("RustMTM test").unwrap();
        request.set(Awake::System).unwrap();
        request.set(Awake::System).unwrap();
        assert_eq!(request.held.lock().unwrap().len(), 1);
        request.clear(Awake::System).unwrap();
        assert!(request.held.lock().unwrap().is_empty());
        if let Some(b) = battery() {
            assert!(b.percent.is_some());
        }
    }

    fn sample(xml: &str) -> Option<BatteryDetails> {
        let list = ffi::property_list(
            format!("<plist version=\"1.0\"><dict>{xml}</dict></plist>").as_bytes(),
        )
        .unwrap();
        details(|key| list.get(key))
    }

    #[test]
    fn reads_an_apple_silicon_battery() {
        let d = sample(
            "<key>CurrentCapacity</key><integer>62</integer>
             <key>MaxCapacity</key><integer>100</integer>
             <key>CycleCount</key><integer>400</integer>
             <key>Voltage</key><integer>11800</integer>
             <key>Amperage</key><integer>600</integer>
             <key>IsCharging</key><true/><key>FullyCharged</key><false/>
             <key>TimeRemaining</key><integer>122</integer>
             <key>BatteryData</key><dict>
               <key>DesignCapacity</key><integer>5100</integer>
               <key>AppleRawMaxCapacity</key><integer>4000</integer>
             </dict>",
        )
        .unwrap();
        assert_eq!(
            d,
            BatteryDetails {
                charging: true,
                fully_charged: false,
                minutes_to_full: Some(122),
                cycles: Some(400),
                volts: Some(11.8),
                milliamps: Some(600.0),
                design: Some(5100),
                full: Some(4000),
                celsius: None,
            }
        );
    }

    #[test]
    fn reads_an_intel_battery_in_use() {
        let d = sample(
            "<key>BatteryInstalled</key><true/>
             <key>MaxCapacity</key><integer>6200</integer>
             <key>DesignCapacity</key><integer>7300</integer>
             <key>Temperature</key><integer>3045</integer>
             <key>Amperage</key><integer>-1250</integer>
             <key>IsCharging</key><false/>
             <key>AvgTimeToFull</key><integer>65535</integer>",
        )
        .unwrap();
        assert_eq!((d.design, d.full), (Some(7300), Some(6200)));
        assert_eq!(d.celsius, Some(30.45));
        assert_eq!(d.milliamps, Some(-1250.0));
        assert_eq!((d.minutes_to_full, d.cycles, d.volts), (None, None, None));
    }

    #[test]
    fn no_battery_and_estimates_are_not_values() {
        assert_eq!(sample("<key>BatteryInstalled</key><false/>"), None);
        let d = sample(
            "<key>IsCharging</key><true/><key>AvgTimeToFull</key><integer>65535</integer>
             <key>MaxCapacity</key><integer>100</integer>",
        )
        .unwrap();
        assert_eq!((d.minutes_to_full, d.full), (None, None));
    }
}
