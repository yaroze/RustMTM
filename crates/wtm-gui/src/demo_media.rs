//! A believable but synthetic PC for screenshots and the README's short
//! clips. Nothing here reads the computer it runs on.
//!
//! One clip is rendered per run, by one harness on one GPU device, so the
//! driver's memory stays bounded:
//!
//! ```powershell
//! $env:WTM_DEMO_CLIP = 'processes'   # see `CLIPS`
//! cargo test -p wtm-gui --features visual-tests render_demo_clip -- --ignored --test-threads=1
//! ```
//!
//! Frames go to `WTM_DEMO_OUTPUT` (default `target/demo-media`) as
//! `<clip>.rgba`: raw 8-bit RGBA, 1344x980, ten per second. Compressing them
//! in a debug build took most of the run. `scripts/readme-media.ps1` turns
//! them into the images under `docs/media`.

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Pos2, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use wtm_core::control::ProcessRef;
use wtm_core::incidents::{Frame, Process, RecordedAction, Replay};
use wtm_core::{Connection, IconImage, ProcessInfo, Protocol, Snapshot, TcpState};

use super::{App, Tab, UiState};
use crate::backend::{Backend, Data, History, Mode, TopProcess};
use crate::processes::ViewMode;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// As many as `hybrid_topology` describes.
const CORES: usize = 8;
const CLIPS: [&str; 5] = [
    "processes",
    "performance",
    "incidents",
    "file-owners",
    "ports",
];

struct Program {
    pid: u32,
    parent: u32,
    name: &'static str,
    /// Average share of the Mac and how far it swings.
    cpu: (f32, f32),
    memory_mib: u64,
    threads: u32,
    handles: u32,
    gpu: f32,
    /// Bytes per second.
    disk: f64,
    net: f64,
    color: [u8; 3],
}

#[rustfmt::skip]
const PROGRAMS: [Program; 22] = [
    Program { pid: 7312, parent: 4, name: "explorer.exe", cpu: (0.4, 0.3), memory_mib: 168, threads: 96, handles: 3921, gpu: 0.6, disk: 0.0, net: 0.0, color: [240, 190, 70] },
    Program { pid: 9120, parent: 7312, name: "editor.exe", cpu: (3.2, 1.8), memory_mib: 486, threads: 42, handles: 1184, gpu: 4.1, disk: 48_000.0, net: 1_800.0, color: [52, 140, 230] },
    Program { pid: 9644, parent: 9120, name: "editor.exe", cpu: (1.1, 0.8), memory_mib: 312, threads: 21, handles: 612, gpu: 0.0, disk: 0.0, net: 0.0, color: [52, 140, 230] },
    Program { pid: 9688, parent: 9120, name: "rust-analyzer.exe", cpu: (6.4, 4.5), memory_mib: 1840, threads: 38, handles: 404, gpu: 0.0, disk: 310_000.0, net: 0.0, color: [214, 110, 70] },
    Program { pid: 10404, parent: 9120, name: "node.exe", cpu: (8.9, 3.4), memory_mib: 734, threads: 23, handles: 377, gpu: 0.0, disk: 92_000.0, net: 214_000.0, color: [104, 170, 80] },
    Program { pid: 10452, parent: 10404, name: "node.exe", cpu: (2.7, 1.5), memory_mib: 268, threads: 14, handles: 246, gpu: 0.0, disk: 12_000.0, net: 38_000.0, color: [104, 170, 80] },
    Program { pid: 11208, parent: 7312, name: "browser.exe", cpu: (4.6, 2.2), memory_mib: 612, threads: 64, handles: 2210, gpu: 7.4, disk: 22_000.0, net: 640_000.0, color: [70, 180, 200] },
    Program { pid: 11340, parent: 11208, name: "browser.exe", cpu: (5.8, 3.6), memory_mib: 894, threads: 31, handles: 730, gpu: 11.2, disk: 0.0, net: 1_260_000.0, color: [70, 180, 200] },
    Program { pid: 11412, parent: 11208, name: "browser.exe", cpu: (0.9, 0.7), memory_mib: 341, threads: 22, handles: 488, gpu: 0.0, disk: 0.0, net: 4_100.0, color: [70, 180, 200] },
    Program { pid: 11576, parent: 11208, name: "browser.exe", cpu: (0.3, 0.2), memory_mib: 187, threads: 19, handles: 402, gpu: 0.0, disk: 0.0, net: 0.0, color: [70, 180, 200] },
    Program { pid: 12044, parent: 7312, name: "terminal.exe", cpu: (0.6, 0.4), memory_mib: 94, threads: 28, handles: 641, gpu: 1.2, disk: 0.0, net: 0.0, color: [130, 130, 145] },
    Program { pid: 12160, parent: 12044, name: "pwsh.exe", cpu: (0.2, 0.2), memory_mib: 88, threads: 24, handles: 702, gpu: 0.0, disk: 0.0, net: 0.0, color: [80, 110, 200] },
    Program { pid: 12988, parent: 12160, name: "cargo.exe", cpu: (1.4, 0.9), memory_mib: 71, threads: 9, handles: 214, gpu: 0.0, disk: 640_000.0, net: 0.0, color: [200, 120, 60] },
    Program { pid: 13020, parent: 12988, name: "rustc.exe", cpu: (14.6, 5.2), memory_mib: 1312, threads: 18, handles: 231, gpu: 0.0, disk: 2_900_000.0, net: 0.0, color: [200, 120, 60] },
    Program { pid: 8816, parent: 7312, name: "music.exe", cpu: (0.8, 0.4), memory_mib: 274, threads: 47, handles: 1013, gpu: 0.9, disk: 0.0, net: 41_000.0, color: [70, 190, 110] },
    Program { pid: 8960, parent: 7312, name: "chat.exe", cpu: (0.7, 0.5), memory_mib: 398, threads: 52, handles: 1288, gpu: 0.4, disk: 0.0, net: 9_200.0, color: [120, 100, 215] },
    Program { pid: 9016, parent: 7312, name: "spreadsheet.exe", cpu: (0.5, 0.4), memory_mib: 226, threads: 34, handles: 1420, gpu: 0.0, disk: 0.0, net: 0.0, color: [50, 150, 95] },
    Program { pid: 7884, parent: 7312, name: "cloudsync.exe", cpu: (1.2, 0.9), memory_mib: 143, threads: 41, handles: 968, gpu: 0.0, disk: 184_000.0, net: 96_000.0, color: [60, 130, 215] },
    Program { pid: 1712, parent: 4, name: "dwm.exe", cpu: (1.6, 0.5), memory_mib: 132, threads: 27, handles: 1804, gpu: 5.3, disk: 0.0, net: 0.0, color: [95, 150, 215] },
    Program { pid: 6204, parent: 4, name: "postgres.exe", cpu: (1.9, 1.1), memory_mib: 418, threads: 12, handles: 366, gpu: 0.0, disk: 410_000.0, net: 12_600.0, color: [75, 115, 165] },
    Program { pid: 14112, parent: 7312, name: "rustwtm.exe", cpu: (0.3, 0.1), memory_mib: 58, threads: 14, handles: 391, gpu: 0.4, disk: 0.0, net: 0.0, color: [235, 120, 60] },
    Program { pid: 5096, parent: 4, name: "SearchHost.exe", cpu: (0.1, 0.1), memory_mib: 121, threads: 33, handles: 1126, gpu: 0.0, disk: 0.0, net: 0.0, color: [90, 160, 220] },
];

/// Repeatable noise in -1..=1 for a sample and a series.
fn noise(sample: usize, series: u32) -> f32 {
    let mut x = (sample as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(series).wrapping_mul(0xD1B5_4A32_D192_ED03));
    x ^= x >> 31;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 29;
    (x % 2001) as f32 / 1000.0 - 1.0
}

/// A load that drifts, jitters and now and then has a busy stretch.
fn wander(sample: usize, series: u32, base: f32, swing: f32) -> f32 {
    let s = sample as f32;
    let k = series as f32;
    let drift = (s * 0.045 + k).sin() * 0.45 + (s * 0.13 + k * 1.7).sin() * 0.25;
    let busy = ((s * 0.021 + k * 0.6).sin() - 0.72).max(0.0) * 3.0;
    (base + swing * (drift + busy + 0.35 * noise(sample, series))).max(0.0)
}

fn path_of(name: &str) -> String {
    format!(r"C:\Program Files\Demo\{name}")
}

/// A rounded tile with a plain mark: an icon that is nobody's logo.
fn icon(color: [u8; 3], shape: u32) -> IconImage {
    const SIZE: i32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = ((2 * x - SIZE + 1).abs(), (2 * y - SIZE + 1).abs());
            let corner = ((dx - 19).max(0).pow(2) + (dy - 19).max(0).pow(2)) <= 100;
            let mark = match shape % 4 {
                0 => dx * dx + dy * dy <= 196 && dx * dx + dy * dy >= 64,
                1 => dx <= 15 && (dy <= 2 || (9..=13).contains(&dy)),
                2 => dx + dy <= 15,
                _ => dx <= 13 && dy <= 13 && (dx >= 8 || dy >= 8),
            };
            let [r, g, b] = if mark { [250, 250, 250] } else { color };
            rgba.extend([r, g, b, if corner { 255 } else { 0 }]);
        }
    }
    IconImage {
        size: SIZE as u32,
        rgba,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn created(i: usize) -> i64 {
    let seconds = now_ms() / 1000 / 86_400 * 86_400;
    116_444_736_000_000_000 + (seconds as i64 - 9000 + i as i64 * 140) * 10_000_000
}

fn processes(sample: usize) -> Vec<ProcessInfo> {
    // Programs get busy together, so the Mac's own graph has a shape too.
    let pace = wander(sample, 1, 0.62, 0.34).min(1.15);
    PROGRAMS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut row = crate::ui_tests::proc(p.pid, p.parent, p.name, 0.0);
            // Task Manager style readings change once a second or so.
            row.cpu_percent = pace * wander(sample, p.pid, p.cpu.0, p.cpu.1);
            let memory = p.memory_mib as f32 * (1.0 + 0.012 * noise(sample / 3, p.pid));
            row.private_working_set = (f64::from(memory) * MIB as f64) as u64;
            row.working_set = row.private_working_set + 46 * MIB;
            row.private_bytes = row.private_working_set + 118 * MIB;
            row.thread_count = p.threads;
            row.handle_count = p.handles;
            row.gpu_percent = wander(sample, p.pid + 1, p.gpu, p.gpu * 0.3);
            row.gpu_memory = if p.gpu > 0.0 {
                p.memory_mib / 4 * MIB
            } else {
                0
            };
            let swing = |k: u32, base: f64| {
                f64::from(wander(sample, p.pid + k, base as f32, base as f32 * 0.6))
            };
            row.io_read_rate = swing(2, p.disk * 0.7);
            row.io_write_rate = swing(3, p.disk * 0.3);
            row.net_rx_rate = swing(4, p.net * 0.9);
            row.net_tx_rate = swing(5, p.net * 0.1);
            row.create_time = created(i);
            row
        })
        .collect()
}

fn snapshot(sample: usize) -> Snapshot {
    let mut snap = crate::ui_tests::snapshot();
    snap.processes = processes(sample);
    snap.net_traced = true;
    snap.taken_at_ms = now_ms();
    let sum = |f: fn(&ProcessInfo) -> f64| snap.processes.iter().map(f).sum::<f64>();
    let s = &mut snap.system;
    s.cpu_percent = sum(|p| f64::from(p.cpu_percent)).min(100.0) as f32;
    s.logical_cpus = CORES as u32;
    s.memory_total = 32 * GIB;
    s.memory_available =
        32 * GIB - (sum(|p| p.private_working_set as f64) as u64 + 6 * GIB + 400 * MIB);
    s.commit_limit = 38 * GIB;
    s.commit_available = 17 * GIB;
    s.gpu_percent = snap
        .processes
        .iter()
        .map(|p| p.gpu_percent)
        .fold(0.0, f32::max)
        + 6.0;
    s.process_count = snap.processes.len();
    s.thread_count = snap
        .processes
        .iter()
        .map(|p| u64::from(p.thread_count))
        .sum();
    s.handle_count = snap
        .processes
        .iter()
        .map(|p| u64::from(p.handle_count))
        .sum();
    s.core_percent = (0..CORES as u32)
        .map(|core| {
            let share = [1.5, 1.35, 1.0, 1.1, 0.9, 0.8, 0.4, 0.3][core as usize];
            wander(sample, 40 + core, s.cpu_percent * share, 16.0).min(100.0)
        })
        .collect();
    s.net_rx_rate = sum(|p| p.net_rx_rate);
    s.net_tx_rate = sum(|p| p.net_tx_rate);
    s.io_read_rate = sum(|p| p.io_read_rate);
    s.io_write_rate = sum(|p| p.io_write_rate);
    s.disks = vec![wtm_core::DiskUsage {
        name: "0 C:".into(),
        active_percent: wander(sample, 90, 21.0, 12.0),
        read_rate: s.io_read_rate,
        write_rate: s.io_write_rate,
        response_ms: 0.4,
        queue_length: 0.1,
    }];
    let gpu = s.gpu_percent;
    s.gpu_engines = vec![
        ("3D".into(), gpu),
        ("Video Decode".into(), 4.0 + noise(sample, 91)),
        ("Copy".into(), 1.0),
    ];
    s.net_adapters = vec![wtm_core::NetAdapterUsage {
        luid: 1,
        name: "Ethernet".into(),
        description: "2.5 Gigabit network adapter".into(),
        if_type: 6,
        link_speed: 2_500_000_000,
        rx_rate: s.net_rx_rate,
        tx_rate: s.net_tx_rate,
    }];
    snap
}

/// Fills the graphs up to the first sample shown.
fn history() -> History {
    let mut h = History::default();
    let len = crate::backend::HISTORY_LEN;
    let end = now_ms();
    h.cores = vec![Default::default(); CORES];
    h.core_kernel = vec![Default::default(); CORES];
    for i in 0..len {
        record(&mut h, &snapshot(i), end - (len - 1 - i) as u64 * 1000);
    }
    h
}

/// Adds one sample to the graphs, dropping the oldest when they are full.
fn record(h: &mut History, snap: &Snapshot, at: u64) {
    fn push<T>(series: &mut std::collections::VecDeque<T>, value: T, len: usize) {
        if series.len() == len {
            series.pop_front();
        }
        series.push_back(value);
    }
    let len = crate::backend::HISTORY_LEN;
    let s = &snap.system;
    push(&mut h.times, at, len);
    push(&mut h.cpu, s.cpu_percent, len);
    let memory = s.memory_used() as f64 / s.memory_total as f64 * 100.0;
    push(&mut h.memory, memory as f32, len);
    push(&mut h.gpu, s.gpu_percent, len);
    push(&mut h.net_rx, s.net_rx_rate as f32, len);
    push(&mut h.net_tx, s.net_tx_rate as f32, len);
    push(&mut h.io_read, s.io_read_rate as f32, len);
    push(&mut h.io_write, s.io_write_rate as f32, len);
    for (core, &load) in s.core_percent.iter().enumerate() {
        let len = crate::backend::CORE_HISTORY_LEN;
        push(&mut h.cores[core], load, len);
        push(&mut h.core_kernel[core], load * 0.22, len);
    }
    let top = snap
        .processes
        .iter()
        .max_by(|a, b| a.cpu_percent.total_cmp(&b.cpu_percent))
        .unwrap();
    let top = TopProcess {
        name: top.name.clone(),
        cpu: top.cpu_percent,
    };
    push(&mut h.top_cpu, Some(top), len);
}

fn connections() -> Vec<Connection> {
    let tcp = |local: &str, remote: Option<&str>, pid| Connection {
        protocol: Protocol::Tcp,
        local: local.parse().unwrap(),
        remote: remote.map(|r| r.parse().unwrap()),
        state: Some(if remote.is_some() {
            TcpState::Established
        } else {
            TcpState::Listen
        }),
        pid,
    };
    // Remote addresses are from the ranges reserved for documentation.
    vec![
        tcp("0.0.0.0:3000", None, 10404),
        tcp("127.0.0.1:3000", Some("127.0.0.1:52144"), 10404),
        tcp("127.0.0.1:3000", Some("127.0.0.1:52151"), 10404),
        tcp("127.0.0.1:52144", Some("127.0.0.1:3000"), 11340),
        tcp("127.0.0.1:5432", None, 6204),
        tcp("127.0.0.1:5432", Some("127.0.0.1:52160"), 6204),
        tcp("127.0.0.1:52160", Some("127.0.0.1:5432"), 10404),
        tcp("127.0.0.1:9229", None, 10452),
        tcp("0.0.0.0:22000", None, 7884),
        tcp("192.0.2.10:52201", Some("198.51.100.24:443"), 11208),
        tcp("192.0.2.10:52207", Some("203.0.113.80:443"), 8816),
        tcp("192.0.2.10:52219", Some("198.51.100.7:443"), 8960),
    ]
}

/// The synthetic PC, with full graphs.
pub(super) fn data() -> Data {
    let mut d = crate::ui_tests::data();
    // What the plain fixture says about alpha.exe and beta.exe.
    d.events.clear();
    d.details = None;
    d.message = None;
    d.mode = Mode::Service {
        admin: true,
        verified: true,
    };
    d.elevated = true;
    d.cpu_topology = Some(crate::ui_tests::hybrid_topology());
    if let Some(status) = d.status.as_mut() {
        status.managed.clear();
        status.app_limits.clear();
        status.foreground = Some("editor.exe".into());
        status.rescue_core = None;
    }
    d.config = Some(Ok((
        "config.toml".into(),
        wtm_policy::DEFAULT_CONFIG_TOML.into(),
    )));
    d.connections = Some(Ok(connections()));
    let snap = snapshot(crate::backend::HISTORY_LEN - 1);
    d.image_paths = snap
        .processes
        .iter()
        .map(|p| ((p.pid, p.create_time), path_of(&p.name)))
        .collect();
    d.icons = PROGRAMS
        .iter()
        .map(|p| {
            let shape = p.name.bytes().map(u32::from).sum();
            (path_of(p.name), Some(Arc::new(icon(p.color, shape))))
        })
        .collect::<HashMap<_, _>>();
    // One of each mark; everything else is signed.
    d.trust = PROGRAMS
        .iter()
        .map(|p| {
            let trust = match p.name {
                "cargo.exe" | "rustc.exe" => wtm_sys::modules::FileTrust::Unsigned,
                _ => wtm_sys::modules::FileTrust::Signed,
            };
            (path_of(p.name), trust)
        })
        .collect();
    d.facts = snap
        .processes
        .iter()
        .map(|p| {
            use wtm_core::control::{Architecture, ProcessFacts};
            let old = p.name == "music.exe";
            let facts = ProcessFacts {
                architecture: Some(if old {
                    Architecture::X86
                } else {
                    Architecture::X64
                }),
                ..Default::default()
            };
            ((p.pid, p.create_time), facts)
        })
        .collect();
    d.history = history();
    d.events.push_back(wtm_ipc::Event {
        id: 1,
        unix_ms: now_ms() - 70_000,
        level: wtm_ipc::EventLevel::Info,
        pid: Some(13020),
        name: Some("rustc.exe".into()),
        message: "Governor: priority BelowNormal".into(),
        notify: false,
    });
    d.snapshot = Some(Arc::new(snap));
    d
}

/// A build that made the Mac slow for a few minutes, as the service saw it.
fn replay() -> Replay {
    let end = now_ms();
    let count = 240usize;
    let frames = (0..count)
        .map(|i| {
            let build = (90..150).contains(&i);
            let mut rows = processes(i);
            if build {
                for p in &mut rows {
                    if p.name == "rustc.exe" {
                        p.cpu_percent = 58.0 + 6.0 * noise(i, 7);
                        p.private_working_set = 5 * GIB + 300 * MIB;
                    }
                }
            } else {
                rows.retain(|p| p.name != "rustc.exe" && p.name != "cargo.exe");
            }
            rows.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent));
            Frame {
                at: end - (count - i) as u64 * 5000,
                cpu: rows.iter().map(|p| p.cpu_percent).sum::<f32>().min(100.0),
                memory: rows.iter().map(|p| p.private_working_set).sum::<u64>() + 6 * GIB,
                memory_total: 32 * GIB,
                gpu: 16.0 + 4.0 * noise(i, 8),
                network: rows.iter().map(|p| p.net_rx_rate).sum(),
                io: rows.iter().map(|p| p.io_read_rate).sum(),
                processes: rows
                    .iter()
                    .take(8)
                    .map(|p| Process {
                        target: ProcessRef::from(p),
                        cpu: p.cpu_percent,
                        memory: p.private_working_set,
                        gpu: p.gpu_percent,
                        io: p.io_read_rate,
                        network: p.net_rx_rate,
                    })
                    .collect(),
                partial: false,
                process_network_available: true,
            }
        })
        .collect();
    Replay {
        frames,
        actions: vec![RecordedAction {
            at: end - (count as u64 - 96) * 5000,
            pid: Some(13020),
            name: Some("rustc.exe".into()),
            level: "Info".into(),
            message: "Governor: priority BelowNormal".into(),
        }],
        actions_truncated: false,
    }
}

/// Renders the frames of one clip.
struct Film {
    h: Harness<'static, App>,
    out: std::fs::File,
    frame: usize,
    sample: usize,
    pointer: Pos2,
}

impl Film {
    fn new(clip: &str, state: UiState) -> Self {
        let root = std::env::var_os("WTM_DEMO_OUTPUT").map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/demo-media"),
            std::path::PathBuf::from,
        );
        std::fs::create_dir_all(&root).unwrap();
        let out = std::fs::File::create(root.join(format!("{clip}.rgba"))).unwrap();
        let size = Vec2::new(960.0, 700.0);
        let (backend, _commands) = Backend::offline(data());
        let h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(size)
            .with_pixels_per_point(1.4)
            .with_theme(egui::Theme::Dark)
            .build_eframe(|cc| {
                crate::theme::install_fonts(&cc.egui_ctx);
                cc.egui_ctx.add_font_provider(Arc::new(
                    egui_system_font_provider::SystemFontProvider::new(),
                ));
                crate::theme::apply(&cc.egui_ctx);
                cc.egui_ctx.set_theme(egui::Theme::Dark);
                App {
                    backend,
                    state: UiState {
                        nav_collapsed: Some(true),
                        autostart: Some(false),
                        prefer_administrator: Some(false),
                        check_updates: false,
                        ..state
                    },
                    tray: None,
                    frames: Default::default(),
                }
            });
        let mut film = Self {
            h,
            out,
            frame: 0,
            sample: 0,
            pointer: (size * 0.8).to_pos2(),
        };
        film.h.event(egui::Event::PointerMoved(film.pointer));
        film.h.run_steps(4);
        film
    }

    /// Shows the screen for `tenths` of a second; readings change once a
    /// second.
    fn hold(&mut self, tenths: usize) {
        for _ in 0..tenths {
            if self.frame % 10 == 9 {
                self.sample += 1;
                let next = snapshot(crate::backend::HISTORY_LEN - 1 + self.sample);
                let mut live = self.h.state().backend.data();
                let at = live.history.times.back().unwrap() + 1000;
                record(&mut live.history, &next, at);
                live.snapshot = Some(Arc::new(next));
            }
            self.h.state().backend.data().sample_received_at =
                Some(Instant::now() + Duration::from_secs(60));
            self.h.run_steps(1);
            // The harness draws the pointer itself.
            let image = self.h.render().expect("GPU render");
            assert_eq!((image.width(), image.height()), (1344, 980));
            self.out.write_all(image.as_raw()).unwrap();
            self.frame += 1;
        }
    }

    fn move_to(&mut self, target: Pos2) {
        let from = self.pointer;
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            self.pointer = from + (target - from) * (t * t * (3.0 - 2.0 * t));
            self.h.event(egui::Event::PointerMoved(self.pointer));
            self.hold(1);
        }
    }

    fn click_at(&mut self, target: Pos2) {
        self.move_to(target);
        for pressed in [true, false] {
            self.h.event(egui::Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            self.h.run_steps(1);
        }
    }

    fn click(&mut self, label: &str) {
        let target = self.h.get_all_by_label(label).next().unwrap().rect();
        self.click_at(target.center());
    }

    /// Types into whatever `field` names, a letter at a time.
    fn typed(&mut self, text: &str, field: fn(&mut UiState) -> &mut String) {
        for letter in text.chars() {
            field(&mut self.h.state_mut().state).push(letter);
            self.hold(2);
        }
    }
}

#[test]
#[ignore = "renders one README clip; choose it with WTM_DEMO_CLIP"]
fn render_demo_clip() {
    let clip = std::env::var("WTM_DEMO_CLIP").unwrap_or_else(|_| CLIPS[0].into());
    assert!(CLIPS.contains(&&*clip), "one of {CLIPS:?}");
    let _language = crate::i18n::scope(crate::i18n::Language::English);
    let mut state = UiState::default();
    match &*clip {
        "processes" => {
            state.tab = Tab::Processes;
            let mut film = Film::new(&clip, state);
            film.hold(12);
            film.click("Tree");
            film.hold(14);
            film.typed("node", |s| &mut s.processes.search);
            film.hold(14);
            film.h.state_mut().state.processes.search.clear();
            // The toolbar moves once the search is empty.
            film.h.run_steps(2);
            film.click("Apps");
            film.hold(14);
            assert_eq!(film.h.state().state.processes.mode, ViewMode::Apps);
        }
        "performance" => {
            state.tab = Tab::Performance;
            let mut film = Film::new(&clip, state);
            film.hold(20);
            film.click("CPU performance view");
            film.hold(30);
        }
        "incidents" => {
            state.tab = Tab::History;
            state.history_incidents = true;
            state.incidents = crate::incidents::View::with_replay(data().service_session, replay());
            let mut film = Film::new(&clip, state);
            film.hold(10);
            let screen = film.h.ctx.content_rect();
            for (x, y) in [(0.30, 0.42), (0.56, 0.37), (0.86, 0.45)] {
                film.click_at(screen.lerp_inside(Vec2::new(x, y)));
                film.hold(14);
            }
        }
        "file-owners" => {
            state.tab = Tab::Disks;
            state.disks_locks = true;
            let mut film = Film::new(&clip, state);
            film.hold(10);
            film.h.state_mut().state.file_locks =
                crate::file_locks::View::with_report(wtm_sys::file_locks::Report {
                    path: r"C:\Work\budget-2027.xlsx".into(),
                    files_checked: 1,
                    partial: false,
                    warnings: vec![],
                    lockers: vec![
                        locker(9016, "spreadsheet.exe"),
                        locker(7884, "cloudsync.exe"),
                    ],
                });
            film.hold(16);
            film.click("Inspect process");
            film.hold(16);
        }
        "ports" => {
            state.tab = Tab::Ports;
            let mut film = Film::new(&clip, state);
            film.hold(12);
            film.typed("3000", |s| &mut s.ports.search);
            film.hold(24);
        }
        _ => unreachable!(),
    }
}

fn locker(pid: u32, name: &str) -> wtm_sys::file_locks::Locker {
    let i = PROGRAMS.iter().position(|p| p.pid == pid).unwrap();
    wtm_sys::file_locks::Locker {
        pid,
        create_time: created(i),
        name: name.into(),
        service: String::new(),
        reason: wtm_sys::file_locks::Hold::OpenFile,
    }
}
