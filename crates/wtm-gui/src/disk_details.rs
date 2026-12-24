//! Device health presentation from measured values, with no invented thresholds.
use eframe::egui::{self, RichText, Ui};
use wtm_core::devices::Device;
fn field<'a>(d: &'a Device, name: &str) -> Option<&'a str> {
    d.fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.value.as_str())
}
fn metric(d: &Device, id: &str) -> Option<f64> {
    d.metrics
        .iter()
        .find(|m| m.id == id)
        .and_then(|m| m.value)
        .filter(|v| v.is_finite())
}
fn lifetime(d: &Device, name: &str) -> Option<String> {
    let bytes = field(d, name)?.parse::<u128>().ok()?.checked_mul(512_000)?;
    Some(crate::devices::drive_size(bytes as f64))
}
fn value(ui: &mut Ui, title: &str, text: &str) {
    ui.weak(crate::i18n::tr(title));
    ui.label(RichText::new(text).size(22.0));
}
fn property(ui: &mut Ui, title: &str, display: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).weak());
        let response = ui.label(display);
        crate::context_actions::copy_text(
            &response,
            ("disk-property", response.id, title, display),
            title,
            display,
        );
    });
}
/// What the drive reports; what it does not is left out.
pub fn show(ui: &mut Ui, d: &Device) {
    if d.fields.iter().any(|f| is_health(&f.name)) || !d.metrics.is_empty() {
        crate::theme::card(ui, crate::i18n::tr("Health"), |ui| health(ui, d));
    }
    let (log, specifications): (Vec<_>, Vec<_>) = d.fields.iter().partition(|f| is_health(&f.name));
    if !specifications.is_empty() {
        crate::theme::card(ui, crate::i18n::tr("Hardware specifications"), |ui| {
            let columns = if ui.available_width() >= 650.0 { 2 } else { 1 };
            for row in specifications.chunks(columns) {
                ui.columns(columns, |cols| {
                    for (col, f) in cols.iter_mut().zip(row) {
                        let (name, value) = crate::devices::field_text(f);
                        property(col, name, &value);
                    }
                });
            }
        });
    }
    if !log.is_empty() {
        crate::theme::card(ui, "SMART / NVMe", |ui| {
            let columns = if ui.available_width() >= 650.0 { 2 } else { 1 };
            let rows = log.len().div_ceil(columns);
            ui.columns(columns, |cols| {
                for (index, col) in cols.iter_mut().enumerate() {
                    for f in log.iter().skip(index * rows).take(rows) {
                        let (name, value) = crate::devices::field_text(f);
                        let name = if f.name == "NVMe critical warning bits" {
                            crate::i18n::tr("Warnings")
                        } else {
                            name
                        };
                        property(col, name, &value);
                        crate::theme::divider(col);
                    }
                }
            });
        });
    }
}
fn health(ui: &mut Ui, d: &Device) {
    let bar = |ui: &mut Ui, percent: f64| {
        ui.add(
            egui::ProgressBar::new((percent / 100.0) as f32)
                .corner_radius(0.0)
                .desired_height(7.0)
                .fill(crate::theme::text_color(ui, crate::theme::disk_read()))
                .desired_width(ui.available_width()),
        );
    };
    let percent = |v: f64| crate::i18n::percent(format!("{v:.0}"));
    let critical = field(d, "NVMe critical warning bits")
        .and_then(|v| u8::from_str_radix(v.trim_start_matches("0x"), 16).ok())
        .filter(|bits| *bits != 0);
    ui.horizontal_wrapped(|ui| {
        ui.weak(crate::i18n::tr("macOS device telemetry"));
        if let Some(time) = i64::try_from(d.at)
            .ok()
            .and_then(chrono::DateTime::from_timestamp_millis)
        {
            ui.weak(
                time.with_timezone(&chrono::Local)
                    .format("%H:%M:%S")
                    .to_string(),
            );
        }
    });
    let status = ["SMART status", "Storage health"]
        .into_iter()
        .find_map(|name| Some((name, field(d, name)?)));
    match (critical, status) {
        (Some(bits), status) => {
            value(
                ui,
                status.map_or("Storage health", |s| s.0),
                crate::i18n::tr("Warnings"),
            );
            ui.weak(format!("NVMe · 0x{bits:02X}"));
        }
        (None, Some((name, text))) => value(ui, name, crate::i18n::tr(text)),
        (None, None) => {}
    }
    let remaining = metric(d, "nvme-remaining")
        .map(|v| ("NVMe remaining endurance", v))
        .or_else(|| Some(("Wear used", metric(d, "wear")?)));
    let temperature = metric(d, "nvme-temperature")
        .map(|v| ("NVMe temperature", v))
        .or_else(|| Some(("Temperatures", metric(d, "temperature")?)));
    let spare = metric(d, "nvme-spare").map(|v| ("NVMe available spare", v));
    let readings: Vec<(&str, String, Option<f64>)> = [
        remaining.map(|(name, v)| (name, percent(v), Some(v))),
        temperature.map(|(name, v)| (name, format!("{v:.0} °C"), None)),
        spare.map(|(name, v)| (name, percent(v), Some(v))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let columns = if ui.available_width() >= 600.0 { 3 } else { 1 };
    for row in readings.chunks(columns) {
        ui.columns(columns, |cols| {
            for (col, (name, text, share)) in cols.iter_mut().zip(row) {
                value(col, name, text);
                if let Some(share) = share {
                    bar(col, *share);
                }
            }
        });
    }
    let counters: Vec<(&str, String)> = [
        (
            "Total data read",
            lifetime(d, "Data read units (512000 bytes)"),
        ),
        (
            "Total data written",
            lifetime(d, "Data written units (512000 bytes)"),
        ),
        (
            "Power-on time",
            field(d, "NVMe power-on hours")
                .and_then(|h| h.parse().ok())
                .or_else(|| metric(d, "hours").map(|v| v as u64))
                .map(crate::i18n::hours),
        ),
        (
            "NVMe power cycles",
            field(d, "NVMe power cycles").map(str::to_owned),
        ),
        (
            "Unsafe shutdowns",
            field(d, "Unsafe shutdowns").map(str::to_owned),
        ),
        ("Media errors", field(d, "Media errors").map(str::to_owned)),
    ]
    .into_iter()
    .filter_map(|(name, text)| Some((name, text?)))
    .collect();
    if counters.is_empty() {
        return;
    }
    crate::theme::divider(ui);
    let columns = if ui.available_width() >= 800.0 {
        6
    } else if ui.available_width() >= 500.0 {
        3
    } else {
        2
    };
    for row in counters.chunks(columns) {
        ui.columns(columns, |cols| {
            for (col, (name, text)) in cols.iter_mut().zip(row) {
                col.weak(crate::i18n::tr(name));
                col.label(text);
            }
        });
    }
}
fn is_health(name: &str) -> bool {
    name.starts_with("NVMe ")
        || name.starts_with("Data read units")
        || name.starts_with("Data written units")
        || matches!(
            name,
            "SMART status" | "Storage health" | "Unsafe shutdowns" | "Media errors"
        )
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    #[test]
    fn absent_health_readings_are_left_out_and_critical_bits_override_healthy() {
        let mut d = Device {
            id: "d".into(),
            kind: "Disk".into(),
            name: "Unknown controller".into(),
            at: 0,
            fields: vec![],
            metrics: vec![],
            warning: String::new(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([780.0, 1200.0])
            .build_ui_state(|ui, d: &mut Device| show(ui, d), d.clone());
        h.run();
        assert!(h.query_all_by_label("Unavailable").next().is_none());
        assert!(h.query_by_label("Health").is_none(), "nothing to show");
        assert!(h.query_by_label("100%").is_none());
        assert!(h.query_by_label("0 °C").is_none());
        d.fields = vec![
            wtm_core::devices::Field {
                name: "Storage health".into(),
                value: "Healthy".into(),
            },
            wtm_core::devices::Field {
                name: "NVMe critical warning bits".into(),
                value: "0x04".into(),
            },
        ];
        *h.state_mut() = d;
        h.run();
        assert!(h.query_all_by_label("Warnings").count() >= 1);
        assert!(h.query_by_label("NVMe · 0x04").is_some());
    }
    #[test]
    fn lifetime_conversion_is_in_powers_of_ten_and_does_not_wrap() {
        let mut d = Device {
            id: "d".into(),
            kind: "Disk".into(),
            name: "SSD".into(),
            at: 1000,
            fields: vec![],
            metrics: vec![],
            warning: String::new(),
        };
        assert_eq!(lifetime(&d, "Data read units (512000 bytes)"), None);
        d.fields.push(wtm_core::devices::Field {
            name: "Data read units (512000 bytes)".into(),
            value: "2000000".into(),
        });
        assert_eq!(
            lifetime(&d, "Data read units (512000 bytes)"),
            Some("1.02 TB".to_owned())
        );
        d.fields[0].value = u128::MAX.to_string();
        assert_eq!(lifetime(&d, "Data read units (512000 bytes)"), None);
    }
}
