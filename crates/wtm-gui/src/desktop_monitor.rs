//! A small window with live readings that stays on the desktop while RustMTM
//! itself is closed to the tray.
//!
//! It is a deferred viewport: it repaints on its own once a second, also
//! while the main window is hidden and `App::ui` does not run.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Ui, Vec2, ViewportCommand, ViewportId};

use crate::backend::{Data, SampleFreshness};

/// CPU, memory, GPU, disk and network, in this order everywhere.
const LABELS: [&str; 5] = ["CPU", "Memory", "GPU", "Disk I/O", "Network"];
const CELL: Vec2 = Vec2::new(190.0, 34.0);
const MARGIN: f32 = 6.0;
/// Samples behind each reading: the last minute.
const SAMPLES: usize = 60;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub enabled: bool,
    /// The readings shown, in the order of [`LABELS`].
    pub readings: [bool; 5],
    pub one_row: bool,
    pub on_top: bool,
    /// Where the user dragged it, in points.
    pub position: Option<[f32; 2]>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: false,
            readings: [true, true, true, false, true],
            one_row: false,
            on_top: true,
            position: None,
        }
    }
}

impl Preferences {
    fn size(&self) -> Vec2 {
        let shown = self.readings.iter().filter(|on| **on).count().max(1) as f32;
        let cells = if self.one_row {
            Vec2::new(CELL.x * shown, CELL.y)
        } else {
            Vec2::new(CELL.x, CELL.y * shown)
        };
        cells + Vec2::splat(MARGIN * 2.0)
    }
}

/// The preferences are shared with the monitor's window, which writes back
/// where it was dragged and that it was hidden.
#[derive(Default)]
pub struct View {
    shared: Arc<Mutex<Preferences>>,
    /// Where the open window was created. The builder must not follow a
    /// drag: each change would move the window under the pointer again.
    opened_at: Option<Option<Pos2>>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl View {
    pub fn prefs(&self) -> Preferences {
        lock(&self.shared).clone()
    }

    pub fn set_prefs(&mut self, prefs: Preferences) {
        *lock(&self.shared) = prefs;
    }

    /// Keeps the window open while it is wanted. Call on every pass of the
    /// main window, without holding the lock on `data`.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        data: &Arc<Mutex<Data>>,
        window: &Arc<AtomicIsize>,
    ) {
        let prefs = self.prefs();
        if !prefs.enabled {
            self.opened_at = None;
            return;
        }
        let size = prefs.size();
        let position = *self.opened_at.get_or_insert_with(|| {
            let [x, y] = prefs.position?;
            // Not on a monitor that is gone: Windows then chooses the place.
            let center = (Pos2::new(x, y) + size / 2.0) * ctx.pixels_per_point();
            wtm_sys::window::on_a_monitor(center.x as i32, center.y as i32)
                .then_some(Pos2::new(x, y))
        });
        let mut builder = egui::ViewportBuilder::default()
            // Not "RustMTM": a second start looks the main window up by title.
            .with_title("RustMTM desktop monitor")
            .with_inner_size(size)
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(false)
            .with_window_level(if prefs.on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        if let Some(position) = position {
            builder = builder.with_position(position);
        }
        let shared = self.shared.clone();
        let data = data.clone();
        let window = window.clone();
        let language = crate::i18n::Language::current();
        ctx.show_viewport_deferred(
            ViewportId::from_hash_of("desktop-monitor"),
            builder,
            move |ui, _class| {
                let _language = crate::i18n::scope(language);
                let _hues = crate::theme::hue_scope(ui.ctx());
                // The worker asks only the main window to repaint.
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                let mut prefs = lock(&shared).clone();
                let open = contents(ui, &mut prefs, &lock(&data), Instant::now());
                // Read while the window still exists, also as it closes.
                ui.ctx().input(|i| {
                    if let Some(rect) = i.viewport().outer_rect {
                        prefs.position = Some([rect.min.x, rect.min.y]);
                    }
                    if i.viewport().close_requested() {
                        prefs.enabled = false;
                    }
                });
                if !prefs.enabled {
                    // The main window stops asking for this one on its next
                    // pass, which does not come while it is hidden.
                    ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                    ui.ctx().request_repaint_of(ViewportId::ROOT);
                }
                *lock(&shared) = prefs;
                if open {
                    open_main(ui.ctx(), &window);
                }
            },
        );
    }

    pub fn settings(&mut self, ui: &mut Ui) {
        use crate::theme::{icon, option_group, option_switch};
        let mut prefs = self.prefs();
        option_group(ui, crate::i18n::tr("Desktop monitor"));
        option_switch(
            ui,
            icon::MONITOR,
            crate::i18n::tr("Show the desktop monitor"),
            crate::i18n::tr(
                "A small window with live readings that stays open while RustMTM is in the tray. Drag it anywhere; double-click it to open RustMTM.",
            ),
            &mut prefs.enabled,
        );
        if prefs.enabled {
            for (on, label) in prefs.readings.iter_mut().zip(LABELS) {
                option_switch(ui, icon::CHART, crate::i18n::tr(label), "", on);
            }
            option_switch(
                ui,
                icon::VIEW,
                crate::i18n::tr("Readings in one row"),
                "",
                &mut prefs.one_row,
            );
            option_switch(
                ui,
                icon::VIEW,
                crate::i18n::tr("Monitor above other windows"),
                "",
                &mut prefs.on_top,
            );
        }
        self.set_prefs(prefs);
    }
}

/// Shows the main window. Its native handle works while egui paints nothing.
fn open_main(ctx: &egui::Context, window: &AtomicIsize) {
    let raw = window.load(Ordering::Relaxed);
    if raw != 0 {
        wtm_core::window::bring_to_front(raw);
        wtm_core::window::release_topmost(raw);
    }
    for command in [
        ViewportCommand::Visible(true),
        ViewportCommand::Minimized(false),
        ViewportCommand::Focus,
    ] {
        ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
    }
    ctx.request_repaint_of(ViewportId::ROOT);
}

struct Reading {
    text: String,
    series: VecDeque<f32>,
    top: f32,
    color: Color32,
}

/// Every reading; "—" instead of a number that is not current.
fn readings(data: &Data, now: Instant) -> [Reading; 5] {
    let system = data
        .snapshot
        .as_ref()
        .filter(|_| matches!(data.sample_freshness(now), SampleFreshness::Current(_)))
        .map(|s| &s.system);
    let percent = |v: f32| {
        let v = if v.is_finite() {
            v.clamp(0.0, 100.0)
        } else {
            0.0
        };
        crate::i18n::percent(format!("{v:.0}"))
    };
    let rate = |v: f64| format!("{}/s", crate::i18n::bytes(v.max(0.0)));
    let last = |s: &VecDeque<f32>| {
        s.iter()
            .skip(s.len().saturating_sub(SAMPLES))
            .copied()
            .collect()
    };
    let sum = |a: &VecDeque<f32>, b: &VecDeque<f32>| -> VecDeque<f32> {
        let both: VecDeque<f32> = a.iter().zip(b).map(|(a, b)| a + b).collect();
        last(&both)
    };
    let h = &data.history;
    let reading = |text: Option<String>, series: VecDeque<f32>, rates: bool, color| Reading {
        text: text.unwrap_or_else(|| "—".into()),
        top: if rates {
            let peak = series.iter().copied().fold(0.0, f32::max);
            crate::theme::rate_ceiling(f64::from(peak)) as f32
        } else {
            100.0
        },
        series,
        color,
    };
    [
        reading(
            system.map(|s| percent(s.cpu_percent)),
            last(&h.cpu),
            false,
            crate::theme::cpu(),
        ),
        reading(
            system
                .filter(|s| s.memory_total > 0)
                .map(|s| percent(s.memory_used() as f32 / s.memory_total as f32 * 100.0)),
            last(&h.memory),
            false,
            crate::theme::memory(),
        ),
        reading(
            system.map(|s| percent(s.gpu_percent)),
            last(&h.gpu),
            false,
            crate::theme::gpu(),
        ),
        reading(
            system.map(|s| rate(s.io_read_rate + s.io_write_rate)),
            sum(&h.io_read, &h.io_write),
            true,
            crate::theme::disk_read(),
        ),
        reading(
            system.map(|s| rate(s.net_rx_rate + s.net_tx_rate)),
            sum(&h.net_rx, &h.net_tx),
            true,
            crate::theme::net_rx(),
        ),
    ]
}

/// Draws the monitor. True when the main window should open.
fn contents(ui: &mut Ui, prefs: &mut Preferences, data: &Data, now: Instant) -> bool {
    let area = ui.max_rect();
    let visuals = ui.visuals().clone();
    let painter = ui.painter().clone();
    painter.rect_filled(area, 0.0, visuals.panel_fill);
    painter.rect_stroke(
        area,
        0.0,
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let whole = ui.interact(
        area,
        ui.scope_id().with("desktop-monitor"),
        egui::Sense::click_and_drag(),
    );
    if whole.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let readings = readings(data, now);
    let shown = readings
        .iter()
        .zip(LABELS)
        .zip(prefs.readings)
        .filter(|(_, on)| *on);
    for (slot, ((reading, label), _)) in shown.enumerate() {
        let step = if prefs.one_row {
            Vec2::new(CELL.x, 0.0)
        } else {
            Vec2::new(0.0, CELL.y)
        };
        let cell = Rect::from_min_size(area.min + Vec2::splat(MARGIN) + step * slot as f32, CELL)
            .shrink(2.0);
        crate::theme::sparkline(
            &painter,
            cell,
            &reading.series,
            reading.top,
            SAMPLES,
            reading.color.gamma_multiply(0.55),
        );
        let text = |ui: &mut Ui, layout, text: egui::RichText| {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(cell.shrink2(Vec2::new(6.0, 0.0)))
                    .layout(layout),
                |ui| ui.add(egui::Label::new(text).selectable(false)),
            );
        };
        text(
            ui,
            egui::Layout::left_to_right(egui::Align::Center),
            egui::RichText::new(crate::i18n::tr(label)).size(12.0),
        );
        text(
            ui,
            egui::Layout::right_to_left(egui::Align::Center),
            egui::RichText::new(&reading.text).size(15.0).strong(),
        );
    }
    // Only under the pointer, so it covers no reading otherwise.
    if ui.rect_contains_pointer(area) {
        let corner =
            Rect::from_min_size(area.right_top() - Vec2::new(20.0, 0.0), Vec2::splat(20.0));
        let hide = ui
            .put(corner, egui::Button::new("×").small())
            .on_hover_text(crate::i18n::tr("Hide"));
        if hide.clicked() {
            prefs.enabled = false;
        }
    }
    whole.double_clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn harness(prefs: Preferences, data: Data) -> Harness<'static, (Preferences, bool)> {
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(prefs.size())
            .build_ui_state(
                move |ui, (prefs, opened): &mut (Preferences, bool)| {
                    *opened |= contents(ui, prefs, &data, Instant::now());
                },
                (prefs, false),
            )
    }

    #[test]
    fn shows_only_the_chosen_readings_with_current_values() {
        let mut h = harness(Preferences::default(), crate::ui_tests::data());
        h.run();
        for text in [
            "CPU",
            "42%",
            "Memory",
            "50%",
            "GPU",
            "12%",
            "Network",
            "2.5 KiB/s",
        ] {
            assert!(h.query_by_label(text).is_some(), "{text}");
        }
        assert!(h.query_by_label("Disk I/O").is_none());
    }

    #[test]
    fn an_outdated_sample_shows_dashes_not_old_numbers() {
        let mut data = crate::ui_tests::data();
        data.sample_error = Some("stopped".into());
        let mut h = harness(Preferences::default(), data);
        h.run();
        assert!(h.query_by_label("42%").is_none());
        assert_eq!(h.query_all_by_label("—").count(), 4);
    }

    #[test]
    fn the_hide_button_turns_the_monitor_off() {
        let mut h = harness(Preferences::default(), crate::ui_tests::data());
        h.run();
        assert!(h.query_by_label("×").is_none(), "covers no reading");
        h.hover_at(Pos2::new(60.0, 20.0));
        h.run();
        h.get_by_label("×").click();
        h.run();
        assert!(!h.state().0.enabled);
        assert!(!h.state().1, "hiding is not opening");
    }

    #[test]
    fn the_window_fits_its_readings_in_a_column_or_a_row() {
        let mut prefs = Preferences::default();
        let column = prefs.size();
        prefs.one_row = true;
        let row = prefs.size();
        assert_eq!(column, Vec2::new(202.0, 148.0));
        assert_eq!(row, Vec2::new(772.0, 46.0));
        // With every reading off there is still something to grab.
        prefs.readings = [false; 5];
        assert_eq!(prefs.size(), Vec2::new(202.0, 46.0));
    }

    // macOS allows windows on the main thread only, which tests do not have.
    #[cfg(windows)]
    /// The part a headless test cannot show: the native window stays and
    /// keeps repainting while the main one is hidden. Opens two windows for
    /// a few seconds; saves nothing.
    #[test]
    #[ignore = "opens native windows on the desktop"]
    fn native_monitor_outlives_the_hidden_main_window() {
        use std::sync::atomic::AtomicUsize;
        struct Demo {
            view: View,
            data: Arc<Mutex<Data>>,
            started: Instant,
            passes: Arc<AtomicUsize>,
            hidden: bool,
        }
        impl eframe::App for Demo {
            fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                let elapsed = self.started.elapsed();
                if elapsed > Duration::from_secs(1) && !self.hidden {
                    self.hidden = true;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                }
                if elapsed > Duration::from_secs(6) {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
                self.passes.fetch_add(1, Ordering::Relaxed);
                self.view
                    .show(ui.ctx(), &self.data, &Arc::new(AtomicIsize::new(0)));
            }
        }
        let passes = Arc::new(AtomicUsize::new(0));
        let mut view = View::default();
        view.set_prefs(Preferences {
            enabled: true,
            position: Some([300.0, 300.0]),
            ..Default::default()
        });
        let shared = view.shared.clone();
        let mut options = eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            viewport: egui::ViewportBuilder::default().with_inner_size([320.0, 200.0]),
            persist_window: false,
            event_loop_builder: Some(Box::new(|builder| {
                use egui_winit::winit::platform::windows::EventLoopBuilderExtWindows as _;
                builder.with_any_thread(true);
            })),
            ..Default::default()
        };
        options.persistence_path = Some(std::env::temp_dir().join("rustmtm-monitor-test.ron"));
        let counted = passes.clone();
        let found = Arc::new(Mutex::new(Vec::new()));
        let seen = found.clone();
        let drawn = shared.clone();
        std::thread::spawn(move || {
            for check in 0..4 {
                if check == 2 {
                    // Long hidden by now: only a repaint of the monitor's
                    // own window fills this in again.
                    lock(&drawn).position = None;
                }
                std::thread::sleep(Duration::from_millis(1200));
                let windows = wtm_sys::window::windows_of(std::process::id());
                lock(&seen).push(
                    windows
                        .iter()
                        .any(|w| w.visible && w.title == "RustMTM desktop monitor"),
                );
            }
        });
        eframe::run_native(
            "RustMTM monitor test",
            options,
            Box::new(move |cc| {
                crate::theme::install_fonts(&cc.egui_ctx);
                crate::theme::apply(&cc.egui_ctx);
                Ok(Box::new(Demo {
                    view,
                    data: Arc::new(Mutex::new(crate::ui_tests::data())),
                    started: Instant::now(),
                    passes: counted,
                    hidden: false,
                }))
            }),
        )
        .unwrap();
        assert!(passes.load(Ordering::Relaxed) > 0);
        assert_eq!(*lock(&found), [true; 4], "open before and after hiding");
        assert!(lock(&shared).position.is_some(), "repainted while hidden");
    }
}
