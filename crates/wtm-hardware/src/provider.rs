//! The requests, and the thread that keeps the fans' leases.

use std::io::{BufRead, Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wtm_core::hardware::{FanChannel, HardwareReport, Sensor, SensorKind};
use wtm_sys::smc::{self, Smc, SystemPower, WriteError};

use crate::fans::{Controller, Fan, Fans, Heat, Key, Refused};

const PROTOCOL: u32 = 2;
const MAX_REQUEST: u64 = 64 * 1024;
const TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(500);
/// How often the temperature is checked while fans are ours.
const HEAT_CHECK: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
struct Request {
    op: String,
    request_id: u64,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    percent: Option<f64>,
}

#[derive(Serialize)]
struct Reply {
    protocol: u32,
    request_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<HardwareReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Controller for Smc {
    fn has(&self, key: Key) -> bool {
        Smc::has(self, smc::Key::new(&key))
    }

    fn read(&self, key: Key) -> Option<f64> {
        Smc::read(self, smc::Key::new(&key))
    }

    fn write(&self, key: Key, value: f64) -> Result<(), Refused> {
        Smc::write(self, smc::Key::new(&key), value).map_err(|e| match e {
            WriteError::Held => Refused::Held,
            WriteError::Failed(e) => Refused::Failed(e.to_string()),
        })
    }
}

struct State {
    smc: Smc,
    fans: Fans,
}

type Shared = Arc<Mutex<State>>;

/// Fans must be given back whatever happened to another thread.
fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn restore(state: &Shared) -> Result<(), String> {
    let State { smc, fans } = &mut *lock(state);
    fans.restore_all(smc, Instant::now())
}

pub fn run() -> ExitCode {
    let control = match std::env::args().nth(1).as_deref() {
        Some("--control") => true,
        Some("--read-only") | None => false,
        Some(_) => {
            eprintln!("usage: mtm-hardware [--read-only | --control]");
            return ExitCode::FAILURE;
        }
    };
    let smc = match Smc::open() {
        Ok(smc) => smc,
        Err(e) => {
            // Request 0: whichever one is waiting gets it.
            send(&Reply {
                protocol: PROTOCOL,
                request_id: 0,
                report: None,
                error: Some(format!("The System Management Controller: {e}")),
            });
            return ExitCode::FAILURE;
        }
    };
    let fans = Fans::new(&smc);
    let state: Shared = Arc::new(Mutex::new(State { smc, fans }));
    let control = control && wtm_sys::shell::is_elevated().unwrap_or(false);
    if control && !hold_fans(&state) {
        return ExitCode::FAILURE;
    }

    let mut stdin = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut stdin).take(MAX_REQUEST).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 && line.last() == Some(&b'\n') => {}
            // Closed, or a request too long to be one of ours.
            _ => break,
        }
        let Ok(request) = serde_json::from_slice::<Request>(&line) else {
            break;
        };
        if !send(&answer(&state, control, &request)) {
            break;
        }
    }
    if control && let Err(e) = restore(&state) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Prepares for setting fans: whatever ends this program or puts the Mac to
/// sleep gives them back first.
fn hold_fans(state: &Shared) -> bool {
    {
        let State { smc, fans } = &mut *lock(state);
        fans.adopt(smc, Instant::now());
        if let Err(e) = fans.restore_all(smc, Instant::now()) {
            eprintln!("{e}");
        }
    }
    let shared = state.clone();
    if let Err(e) = ctrlc::set_handler(move || {
        let failed = restore(&shared).is_err();
        std::process::exit(i32::from(failed));
    }) {
        eprintln!("{e}");
        return false;
    }
    let shared = state.clone();
    if !smc::watch_system_power(move |event| {
        let State { smc, fans } = &mut *lock(&shared);
        match event {
            SystemPower::WillSleep => {
                if let Err(e) = fans.sleep(smc, Instant::now()) {
                    eprintln!("{e}");
                }
            }
            SystemPower::Woke => fans.wake(),
        }
    }) {
        eprintln!("macOS does not announce sleep; fans stay automatic");
        return false;
    }
    let shared = state.clone();
    std::thread::Builder::new()
        .name("fans".into())
        .spawn(move || keep(&shared))
        .is_ok()
}

/// Moves the fans on, and ends leases that were not renewed.
fn keep(state: &Shared) {
    let mut checked: Option<Instant> = None;
    let (mut heat, mut hot) = (Heat::default(), false);
    loop {
        let now = Instant::now();
        let controlling = lock(state).fans.controlling();
        if controlling && checked.is_none_or(|at| now.duration_since(at) >= HEAT_CHECK) {
            checked = Some(now);
            // Without the lock: the first time takes a while.
            let readings = smc::temperatures(|k| chip(k).is_some());
            hot = heat.check(readings.into_iter().map(|(_, t)| t));
        }
        {
            let State { smc, fans } = &mut *lock(state);
            fans.set_hot(hot);
            // A failure is told through `Fans::blocked`.
            let _ = fans.tick(smc, Instant::now());
        }
        std::thread::sleep(if controlling { TICK } else { IDLE_TICK });
    }
}

fn send(reply: &Reply) -> bool {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, reply).is_ok()
        && out.write_all(b"\n").is_ok()
        && out.flush().is_ok()
}

fn answer(state: &Shared, control: bool, request: &Request) -> Reply {
    let mut report = None;
    let result = match request.op.as_str() {
        "sample" => {
            report = Some(sample(state, control));
            Ok(())
        }
        "set" if !control => Err("Setting fans needs the RustMTM service".into()),
        "set" => set(state, &request.channel, request.percent),
        "restore_all" if control => restore(state),
        "restore_all" => Ok(()),
        _ => Err("Unknown request".into()),
    };
    Reply {
        protocol: PROTOCOL,
        request_id: request.request_id,
        report,
        error: result.err(),
    }
}

fn channel_id(fan: u8) -> String {
    format!("smc/fan/{fan}")
}

fn set(state: &Shared, channel: &str, percent: Option<f64>) -> Result<(), String> {
    let State { smc, fans } = &mut *lock(state);
    let fan = fans
        .list
        .iter()
        .find(|f| channel_id(f.index) == channel)
        .ok_or("No such fan")?
        .index;
    fans.set(smc, fan, percent, Instant::now())
}

/// The M3 family names the sensors of its performance cores and GPU unlike
/// the others.
fn is_m3() -> bool {
    static M3: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M3.get_or_init(|| {
        wtm_sys::cpu_info::info()
            .name
            .is_some_and(|n| n.starts_with("Apple M3"))
    })
}

/// What a chip's temperature sensor measures.
fn chip(key: &[u8; 4]) -> Option<&'static str> {
    chip_of(key, is_m3())
}

fn chip_of(key: &[u8; 4], m3: bool) -> Option<&'static str> {
    match key {
        [b'T', b'f', b'0' | b'4', _] if m3 => Some("CPU performance core"),
        [b'T', b'f', b'1' | b'2', _] if m3 => Some("GPU"),
        // Of the chip too, but not known of which part.
        [b'T', b'f', ..] if m3 => Some("Chip"),
        [b'T', b'p', ..] => Some("CPU performance core"),
        [b'T', b'e', ..] => Some("CPU efficiency core"),
        [b'T', b'g' | b'G', ..] => Some("GPU"),
        [b'T', b'C', ..] => Some("CPU"),
        _ => None,
    }
}

fn describe(key: &[u8; 4]) -> Option<(&'static str, &'static str)> {
    if let Some(name) = chip(key) {
        return Some(("Processor", name));
    }
    match key {
        [b'T', b'B', ..] => Some(("Battery", "Battery")),
        [b'T', b'm' | b'M', ..] => Some(("Memory", "Memory")),
        [b'T', b'H', ..] => Some(("Storage", "Storage")),
        // Read 8 to 10 °C in a warm M1 MacBook Pro: no temperature of a part.
        [b'T', b's', b'5', ..] => None,
        [b'T', b's', _, b'P'] => Some(("Enclosure", "Enclosure")),
        // As warm as the chip under load, so not the enclosure.
        [b'T', b's', ..] => Some(("Other", "Other")),
        _ => None,
    }
}

fn fan_name(fan: &Fan, count: usize) -> String {
    match (count, fan.index) {
        (1, _) => "Fan".into(),
        (2, 0) => "Left fan".into(),
        (2, 1) => "Right fan".into(),
        (_, i) => format!("Fan {}", i + 1),
    }
}

fn sample(state: &Shared, control: bool) -> HardwareReport {
    // First, and without the lock: it can take a while.
    let temperatures = smc::temperatures(|k| describe(k).is_some());
    let mut sensors: Vec<Sensor> = temperatures
        .into_iter()
        .filter_map(|(key, value)| {
            let (device, name) = describe(&key.bytes())?;
            Some(Sensor {
                id: format!("smc/{key}"),
                device: device.into(),
                name: format!("{name} ({key})"),
                kind: SensorKind::Temperature,
                value: Some(value as f32),
            })
        })
        .collect();

    let state = lock(state);
    if let Some(watts) = Controller::read(&state.smc, *b"PSTR") {
        sensors.push(Sensor {
            id: "smc/PSTR".into(),
            device: "System".into(),
            name: "Total power".into(),
            kind: SensorKind::Power,
            value: Some(watts as f32),
        });
    }
    let list = &state.fans.list;
    let mut channels = Vec::new();
    for fan in list {
        let name = fan_name(fan, list.len());
        let key = [b'F', b'0' + fan.index, b'A', b'c'];
        let rpm = Controller::read(&state.smc, key);
        sensors.push(Sensor {
            id: format!("{}/rpm", channel_id(fan.index)),
            device: "Fans".into(),
            name: name.clone(),
            kind: SensorKind::Fan,
            value: rpm.map(|v| v as f32),
        });
        if fan.usable() {
            sensors.push(Sensor {
                id: format!("{}/duty", channel_id(fan.index)),
                device: "Fans".into(),
                name: format!("{name} duty"),
                kind: SensorKind::Control,
                value: rpm.map(|v| (v / fan.max_rpm * 100.0).clamp(0.0, 100.0) as f32),
            });
        }
        let reason = if !fan.usable() {
            "The fan's limits are unknown"
        } else if !control {
            "Setting fans needs the RustMTM service"
        } else {
            state.fans.blocked().unwrap_or_default()
        };
        channels.push(FanChannel {
            id: channel_id(fan.index),
            device: "Fans".into(),
            name,
            min_percent: fan.min_percent() as f32,
            max_percent: 100.0,
            writable: reason.is_empty(),
            reason: reason.into(),
        });
    }
    HardwareReport {
        provider: "Apple SMC".into(),
        sampled_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        sensors,
        notice: if list.is_empty() {
            "This Mac has no fans.".into()
        } else {
            String::new()
        },
        channels,
        cooling: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_chips_sensors_of_every_family() {
        for m3 in [false, true] {
            assert_eq!(chip_of(b"Tp09", m3), Some("CPU performance core"));
            assert_eq!(chip_of(b"Te05", m3), Some("CPU efficiency core"));
            assert_eq!(chip_of(b"TB1T", m3), None);
        }
        assert_eq!(chip_of(b"Tf04", true), Some("CPU performance core"));
        assert_eq!(chip_of(b"Tf4E", true), Some("CPU performance core"));
        assert_eq!(chip_of(b"Tf14", true), Some("GPU"));
        assert_eq!(chip_of(b"Tf04", false), None);
    }
}
