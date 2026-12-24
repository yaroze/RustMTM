//! The live Dock icon: which reading it shows and how it is drawn. The
//! backend's worker draws it after each sample, so it does not depend on the
//! window being drawn; `wtm_sys::dock` hands it to macOS.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui::{self, Ui};

use crate::backend::History;

/// What the Dock icon shows, as in Activity Monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Choice {
    CpuUsage,
    #[default]
    CpuHistory,
    Network,
    Disk,
    Application,
}

impl Choice {
    pub const ALL: [Self; 5] = [
        Self::CpuUsage,
        Self::CpuHistory,
        Self::Network,
        Self::Disk,
        Self::Application,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::CpuUsage => "CPU usage",
            Self::CpuHistory => "CPU history",
            Self::Network => "Network usage",
            Self::Disk => "Disk activity",
            Self::Application => "Application icon",
        }
    }

    fn index(self) -> u8 {
        self as u8
    }

    pub fn load(shared: &AtomicU8) -> Self {
        Self::ALL
            .get(usize::from(shared.load(Ordering::Relaxed)))
            .copied()
            .unwrap_or_default()
    }

    pub fn store(self, shared: &AtomicU8) {
        shared.store(self.index(), Ordering::Relaxed);
    }

    /// The shared choice of a new window, before the saved one is read.
    pub fn shared() -> std::sync::Arc<AtomicU8> {
        std::sync::Arc::new(AtomicU8::new(Self::default().index()))
    }
}

pub fn settings(ui: &mut Ui, choice: &mut Choice) {
    crate::theme::option_labelled(
        ui,
        crate::theme::icon::CHART,
        crate::i18n::tr("Dock icon"),
        crate::i18n::tr("Shows a live reading in the Dock, also while the window is hidden."),
        |ui, id| {
            egui::ComboBox::from_id_salt("dock-icon")
                .width(220.0)
                .selected_text(crate::i18n::tr(choice.label()))
                .show_ui(ui, |ui| {
                    for option in Choice::ALL {
                        ui.selectable_value(choice, option, crate::i18n::tr(option.label()));
                    }
                })
                .response
                .labelled_by(id);
        },
    );
}

/// Pixels of the drawn icon: 128 points on a Retina display.
pub const SIZE: usize = 256;
/// The tile leaves the margin macOS icons have.
const MARGIN: usize = 25;
const TILE: usize = SIZE - 2 * MARGIN;
const RADIUS: f32 = 46.0;
/// The charts' area inside the tile.
const INSET: usize = 18;
const LEFT: usize = MARGIN + INSET;
const PLOT: usize = TILE - 2 * INSET;
/// One bar per sample, a gap of one pixel included.
const BAR: usize = 5;
pub const BARS: usize = PLOT / BAR;

const GREEN: [u8; 3] = [79, 199, 120];
const BLUE: [u8; 3] = [90, 180, 245];
const ORANGE: [u8; 3] = [240, 135, 75];
const EMPTY: [u8; 3] = [44, 49, 66];
const BACK: [u8; 3] = [22, 24, 38];

/// The least a full bar stands for, so idle noise stays low.
const RATE_FLOOR: f32 = 100_000.0;

/// What is drawn, every value 0..=1.
#[derive(Debug, Clone, PartialEq)]
pub enum Drawing {
    Meter(f32),
    Bars(Vec<f32>),
    /// Two rates on one scale: the first grows up from the middle, the
    /// second down.
    Mirrored(Vec<f32>, Vec<f32>),
}

fn latest(series: &VecDeque<f32>) -> impl Iterator<Item = f32> + '_ {
    series
        .iter()
        .skip(series.len().saturating_sub(BARS))
        .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
}

/// The newest samples as the choice shows them, oldest first; `None` for the
/// app's own icon.
pub fn drawing(choice: Choice, history: &History) -> Option<Drawing> {
    let mirrored = |up, down| {
        let full = latest(up).chain(latest(down)).fold(RATE_FLOOR, f32::max);
        let share = |series| latest(series).map(|v| v / full).collect();
        Drawing::Mirrored(share(up), share(down))
    };
    let share = |percent: f32| (percent / 100.0).min(1.0);
    Some(match choice {
        Choice::CpuUsage => Drawing::Meter(latest(&history.cpu).last().map_or(0.0, share)),
        Choice::CpuHistory => Drawing::Bars(latest(&history.cpu).map(share).collect()),
        Choice::Network => mirrored(&history.net_rx, &history.net_tx),
        Choice::Disk => mirrored(&history.io_read, &history.io_write),
        Choice::Application => return None,
    })
}

struct Canvas(Vec<u8>);

impl Canvas {
    /// The empty tile, premultiplied at its rounded edge.
    fn tile() -> Self {
        let mut pixels = vec![0; SIZE * SIZE * 4];
        let half = TILE as f32 / 2.0;
        for y in MARGIN..MARGIN + TILE {
            for x in MARGIN..MARGIN + TILE {
                let from_middle = |v: usize| (v as f32 + 0.5 - SIZE as f32 / 2.0).abs();
                let (dx, dy) = (
                    (from_middle(x) - (half - RADIUS)).max(0.0),
                    (from_middle(y) - (half - RADIUS)).max(0.0),
                );
                let cover = (RADIUS - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
                let at = (y * SIZE + x) * 4;
                for (to, from) in pixels[at..at + 3].iter_mut().zip(BACK) {
                    *to = (f32::from(from) * cover) as u8;
                }
                pixels[at + 3] = (255.0 * cover) as u8;
            }
        }
        Self(pixels)
    }

    fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, color: [u8; 3]) {
        for row in y..y + height {
            for column in x..x + width {
                let at = (row * SIZE + column) * 4;
                self.0[at..at + 3].copy_from_slice(&color);
            }
        }
    }
}

/// Pixels of `share` of `full`; anything above nothing shows.
fn height(share: f32, full: usize) -> usize {
    let pixels = (share.clamp(0.0, 1.0) * full as f32).round() as usize;
    if share > 0.0 { pixels.max(1) } else { 0 }
}

/// `SIZE` x `SIZE` RGBA pixels.
pub fn rgba(drawing: &Drawing) -> Vec<u8> {
    let mut canvas = Canvas::tile();
    let bottom = LEFT + PLOT;
    // The newest sample is at the right edge.
    let column = |index: usize, count: usize| LEFT + PLOT - (count - index) * BAR;
    match drawing {
        Drawing::Meter(share) => {
            const STEPS: usize = 14;
            let step = PLOT / STEPS;
            let lit = height(*share, STEPS);
            for index in 0..STEPS {
                let color = match index {
                    _ if index >= lit => EMPTY,
                    11.. => ORANGE,
                    _ => GREEN,
                };
                let y = bottom - (index + 1) * step;
                canvas.fill(LEFT + PLOT / 5, y, PLOT * 3 / 5, step - 3, color);
            }
        }
        Drawing::Bars(shares) => {
            for line in 0..=4 {
                canvas.fill(LEFT, LEFT + line * (PLOT - 1) / 4, PLOT, 1, EMPTY);
            }
            for (index, share) in shares.iter().enumerate() {
                let tall = height(*share, PLOT);
                let x = column(index, shares.len());
                canvas.fill(x, bottom - tall, BAR - 1, tall, GREEN);
            }
        }
        Drawing::Mirrored(up, down) => {
            let middle = LEFT + PLOT / 2;
            canvas.fill(LEFT, middle, PLOT, 1, EMPTY);
            for (index, share) in up.iter().enumerate() {
                let tall = height(*share, PLOT / 2);
                let x = column(index, up.len());
                canvas.fill(x, middle - tall, BAR - 1, tall, BLUE);
            }
            for (index, share) in down.iter().enumerate() {
                let tall = height(*share, PLOT / 2 - 1);
                let x = column(index, down.len());
                canvas.fill(x, middle + 1, BAR - 1, tall, ORANGE);
            }
        }
    }
    canvas.0
}

/// Shows the choice in the Dock after each sample; only what changed since
/// the last call is drawn.
#[derive(Default)]
pub struct Painter {
    shown: Option<Drawing>,
}

impl Painter {
    /// The new picture, `Some(None)` for the app's own icon, `None` when
    /// nothing changed.
    fn update(&mut self, choice: Choice, history: &History) -> Option<Option<Vec<u8>>> {
        let new = drawing(choice, history);
        if new == self.shown {
            return None;
        }
        self.shown = new;
        Some(self.shown.as_ref().map(rgba))
    }

    pub fn paint(&mut self, choice: Choice, history: &History) {
        let Some(picture) = self.update(choice, history) else {
            return;
        };
        #[cfg(all(target_os = "macos", not(test)))]
        wtm_sys::dock::show(picture.map(|rgba| wtm_sys::dock::Picture { size: SIZE, rgba }));
        #[cfg(not(all(target_os = "macos", not(test))))]
        drop(picture);
    }
}

/// Adds the choice to the menu the Dock shows for the app.
#[cfg(all(target_os = "macos", not(test)))]
pub fn add_menu(ctx: &egui::Context, shared: &std::sync::Arc<AtomicU8>) {
    let (current, chosen, ctx) = (shared.clone(), shared.clone(), ctx.clone());
    let added = wtm_sys::dock::add_menu(
        move || wtm_sys::dock::Choices {
            title: crate::i18n::tr("Dock icon").to_owned(),
            items: Choice::ALL
                .iter()
                .map(|c| crate::i18n::tr(c.label()).to_owned())
                .collect(),
            selected: usize::from(Choice::load(&current).index()),
        },
        move |index| {
            if let Some(choice) = Choice::ALL.get(index) {
                choice.store(&chosen);
                ctx.request_repaint();
            }
        },
    );
    if !added {
        eprintln!("The Dock menu could not be added; the choice stays in Settings.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(cpu: impl IntoIterator<Item = f32>) -> History {
        History {
            cpu: cpu.into_iter().collect(),
            ..History::default()
        }
    }

    fn pixel(rgba: &[u8], x: usize, y: usize) -> [u8; 3] {
        let at = (y * SIZE + x) * 4;
        rgba[at..at + 3].try_into().unwrap()
    }

    #[test]
    fn cpu_history_shows_the_newest_samples_with_the_last_one_at_the_right() {
        let long = history((0..300).map(|i| if i == 299 { 100.0 } else { 0.0 }));
        let Some(Drawing::Bars(bars)) = drawing(Choice::CpuHistory, &long) else {
            panic!("bars");
        };
        assert_eq!(bars.len(), BARS);
        assert_eq!(bars.last(), Some(&1.0));
        assert_eq!(bars[..BARS - 1], [0.0; BARS - 1]);

        let picture = rgba(&Drawing::Bars(bars));
        assert_eq!(picture.len(), SIZE * SIZE * 4);
        let top = LEFT + 2;
        assert_eq!(pixel(&picture, LEFT + PLOT - BAR, top), GREEN);
        assert_ne!(pixel(&picture, LEFT + PLOT - 2 * BAR, top), GREEN);
        assert_eq!(picture[3], 0, "the corners are transparent");
    }

    #[test]
    fn the_cpu_meter_follows_the_last_sample() {
        let at = |cpu| drawing(Choice::CpuUsage, &history([90.0, cpu]));
        assert_eq!(at(25.0), Some(Drawing::Meter(0.25)));
        assert_eq!(at(f32::NAN), Some(Drawing::Meter(0.0)));
        assert_eq!(
            drawing(Choice::CpuUsage, &History::default()),
            Some(Drawing::Meter(0.0)),
            "nothing measured yet"
        );
        let lit = |share| {
            let picture = rgba(&Drawing::Meter(share));
            (0..SIZE)
                .filter(|&y| {
                    let color = pixel(&picture, SIZE / 2, y);
                    color == GREEN || color == ORANGE
                })
                .count()
        };
        assert_eq!(lit(0.0), 0);
        assert!(lit(0.01) > 0 && lit(0.01) < lit(0.5) && lit(0.5) < lit(1.0));
    }

    #[test]
    fn rates_share_one_scale_that_leaves_idle_noise_low() {
        let rates = |rx: f32, tx: f32| History {
            net_rx: [rx].into(),
            net_tx: [tx].into(),
            io_read: [tx].into(),
            io_write: [rx].into(),
            ..History::default()
        };
        assert_eq!(
            drawing(Choice::Network, &rates(4e6, 1e6)),
            Some(Drawing::Mirrored(vec![1.0], vec![0.25]))
        );
        assert_eq!(
            drawing(Choice::Disk, &rates(4e6, 1e6)),
            Some(Drawing::Mirrored(vec![0.25], vec![1.0]))
        );
        assert_eq!(
            drawing(Choice::Network, &rates(1e3, 0.0)),
            Some(Drawing::Mirrored(vec![0.01], vec![0.0]))
        );
        let picture = rgba(&Drawing::Mirrored(vec![1.0], vec![0.25]));
        let (x, middle) = (LEFT + PLOT - BAR, LEFT + PLOT / 2);
        assert_eq!(pixel(&picture, x, LEFT + 1), BLUE);
        assert_eq!(pixel(&picture, x, middle + 2), ORANGE);
        assert_eq!(pixel(&picture, x, LEFT + PLOT - 2), BACK);
    }

    #[test]
    fn full_charts_stay_inside_the_tile() {
        for full in [
            Drawing::Meter(2.0),
            Drawing::Bars(vec![9.0; BARS]),
            Drawing::Mirrored(vec![9.0; BARS], vec![9.0; BARS]),
        ] {
            let picture = rgba(&full);
            for (index, pixel) in picture.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (index % SIZE, index / SIZE);
                let inside = |v| (LEFT..LEFT + PLOT).contains(&v);
                if !(inside(x) && inside(y)) {
                    assert!(pixel[..3].iter().zip(BACK).all(|(p, b)| *p <= b), "{x},{y}");
                }
            }
        }
    }

    #[test]
    fn the_app_icon_returns_once_and_unchanged_readings_are_not_drawn_again() {
        let mut painter = Painter::default();
        let data = history([10.0]);
        assert_eq!(painter.update(Choice::Application, &data), None);
        assert!(matches!(
            painter.update(Choice::CpuHistory, &data),
            Some(Some(_))
        ));
        assert_eq!(painter.update(Choice::CpuHistory, &data), None);
        assert_eq!(painter.update(Choice::Application, &data), Some(None));
        assert_eq!(painter.update(Choice::Application, &data), None);
    }

    #[test]
    fn every_choice_survives_the_shared_number() {
        let shared = Choice::shared();
        assert_eq!(Choice::load(&shared), Choice::CpuHistory);
        for choice in Choice::ALL {
            choice.store(&shared);
            assert_eq!(Choice::load(&shared), choice);
        }
        shared.store(200, Ordering::Relaxed);
        assert_eq!(Choice::load(&shared), Choice::CpuHistory);
    }

    #[test]
    fn settings_offer_the_five_choices() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size([900.0, 500.0])
            .build_ui_state(settings, Choice::default());
        h.run();
        for choice in Choice::ALL {
            h.get_by_label("Dock icon").click();
            h.run();
            h.get_by_role_and_label(egui::accesskit::Role::Button, choice.label())
                .click();
            h.run();
            assert_eq!(*h.state(), choice);
        }
    }

    /// Writes the five icons as raw pixels, to look at them:
    /// `DOCK_ICONS=<folder> cargo test -p wtm-gui draws_samples -- --ignored`.
    #[test]
    #[ignore = "writes files to look at"]
    fn draws_samples() {
        let wave = |k: f32| (0..60).map(move |i| 50.0 + 45.0 * (i as f32 / k).sin());
        let data = History {
            cpu: wave(6.0).collect(),
            net_rx: wave(4.0).map(|v| v * 1e5).collect(),
            net_tx: wave(9.0).map(|v| v * 4e4).collect(),
            io_read: wave(7.0).map(|v| v * 1e5).collect(),
            io_write: wave(3.0).map(|v| v * 1e5).collect(),
            ..History::default()
        };
        let folder = std::path::PathBuf::from(std::env::var("DOCK_ICONS").unwrap());
        for choice in Choice::ALL {
            if let Some(drawing) = drawing(choice, &data) {
                std::fs::write(folder.join(format!("{choice:?}.rgba")), rgba(&drawing)).unwrap();
            }
        }
    }
}
