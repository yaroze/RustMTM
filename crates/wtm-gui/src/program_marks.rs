//! Marks beside program names in the process list: 32-bit, unsigned, signed
//! by nobody this Mac trusts, and changed after signing.
//!
//! Signatures are checked offline on one background thread at the lowest
//! priority, as the whole file has to be read and hashed. Each new process has
//! its file checked again: nothing cheaper proves that it is unchanged (its
//! times can be set back, and writes through a mapping leave no trace in the
//! change journal).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, RichText, Ui};
use wtm_sys::modules::FileTrust;

use crate::backend::Data;

/// Results per image path of the running programs.
pub type Trust = HashMap<String, FileTrust>;

/// Finds programs that newly run and has their files checked.
///
/// The checking thread runs only when nothing else wants the processor, so it
/// must never hold a lock the window waits for: on a busy PC it could be
/// stopped while holding it. It sends results and shares nothing but `stop`.
#[derive(Default)]
pub struct Checker {
    /// Processes that ran at the last look. Not their paths: a file may be
    /// replaced while another copy of it still runs.
    live: HashSet<(u32, i64)>,
    /// The results of the running thread; closed when it is done.
    results: Option<Receiver<(String, FileTrust)>>,
    stop: Arc<AtomicBool>,
}

impl Checker {
    /// Call after each sample. Starts at most one thread at a time.
    pub fn refresh(&mut self, data: &Mutex<Data>) {
        let pending = {
            let mut data = data.lock().unwrap_or_else(PoisonError::into_inner);
            self.stop.store(!data.mark_programs, Ordering::Relaxed);
            self.collect(&mut data);
            if self.results.is_some() {
                return;
            }
            self.pending(&mut data)
        };
        if pending.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let stop = self.stop.clone();
        let started = std::thread::Builder::new()
            .name("signatures".into())
            .spawn(move || {
                let _ = wtm_core::control::enter_background_mode();
                check(
                    pending,
                    &stop,
                    wtm_sys::volumes::stays_on_fixed_drives,
                    wtm_sys::modules::file_trust,
                    &tx,
                );
            });
        match started {
            Ok(_) => self.results = Some(rx),
            // Tried again with the next sample.
            Err(_) => self.live.clear(),
        }
    }

    /// Takes over the results that are ready.
    fn collect(&mut self, data: &mut Data) {
        let Some(results) = &self.results else { return };
        loop {
            match results.try_recv() {
                Ok((path, trust)) => {
                    data.trust.insert(path, trust);
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.results = None;
    }

    /// The programs of the processes that started since the last look.
    fn pending(&mut self, data: &mut Data) -> Vec<String> {
        if !data.mark_programs {
            self.live.clear();
            data.trust.clear();
            return Vec::new();
        }
        let running: HashSet<&String> = data.image_paths.values().collect();
        data.trust.retain(|path, _| running.contains(path));
        let mut pending: Vec<_> = data
            .image_paths
            .iter()
            .filter(|(key, path)| !path.is_empty() && !self.live.contains(*key))
            .map(|(_, path)| path.clone())
            .collect();
        pending.sort_unstable();
        pending.dedup();
        self.live = data.image_paths.keys().copied().collect();
        pending
    }
}

/// `local` is asked before a file is touched: opening one on a network or
/// removable drive can stall, and a server named in the path would be sent
/// this account's sign-in. Such files get [`FileTrust::Unknown`].
fn check(
    paths: Vec<String>,
    stop: &AtomicBool,
    local: impl Fn(&str) -> bool,
    trust: impl Fn(&str) -> FileTrust,
    results: &Sender<(String, FileTrust)>,
) {
    for path in paths {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let found = if local(&path) {
            trust(&path)
        } else {
            FileTrust::Unknown
        };
        if results.send((path, found)).is_err() {
            return;
        }
    }
}

/// What is known about a row; for an app, about any of its processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    pub x86: bool,
    pub unsigned: bool,
    pub altered: bool,
    pub untrusted: bool,
}

impl Marks {
    pub fn or(self, other: Self) -> Self {
        Self {
            x86: self.x86 || other.x86,
            unsigned: self.unsigned || other.unsigned,
            altered: self.altered || other.altered,
            untrusted: self.untrusted || other.untrusted,
        }
    }

    fn texts(self) -> impl Iterator<Item = &'static str> {
        let signature = if self.altered {
            Some("Changed after signing")
        } else if self.untrusted {
            Some("Untrusted signature")
        } else {
            self.unsigned.then_some("Unsigned")
        };
        signature.into_iter().chain(self.x86.then_some("32-bit"))
    }

    /// The room the marks take after a name, so that a long name is cut
    /// short before it pushes them out of the column.
    pub fn width(self, ui: &Ui) -> f32 {
        let font = egui::TextStyle::Small.resolve(ui.style());
        self.texts()
            .map(|text| {
                let text = crate::i18n::tr(text).to_owned();
                let galley = ui
                    .painter()
                    .layout_no_wrap(text, font.clone(), egui::Color32::WHITE);
                galley.size().x + ui.spacing().item_spacing.x
            })
            .sum()
    }

    pub fn show(self, ui: &mut Ui) {
        if self.altered {
            let color = crate::theme::text_color(ui, crate::theme::bad());
            ui.label(
                RichText::new(crate::i18n::tr("Changed after signing"))
                    .color(color)
                    .small(),
            )
            .on_hover_text(crate::i18n::tr(
                "The program file does not match its digital signature: it was changed after it was signed.",
            ));
        } else if self.untrusted {
            let color = crate::theme::text_color(ui, crate::theme::warn());
            ui.label(
                RichText::new(crate::i18n::tr("Untrusted signature"))
                    .color(color)
                    .small(),
            )
            .on_hover_text(crate::i18n::tr(
                "The program file is signed, but this Mac does not trust who signed it. The certificate may be self-made, withdrawn, or not known to this Mac.",
            ));
        } else if self.unsigned {
            ui.label(RichText::new(crate::i18n::tr("Unsigned")).weak().small())
                .on_hover_text(crate::i18n::tr(
                    "The program file has no digital signature. Many small or self-built programs have none; it alone does not mean harm.",
                ));
        }
        if self.x86 {
            ui.label(RichText::new(crate::i18n::tr("32-bit")).weak().small());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(paths: &[&str]) -> Data {
        Data {
            mark_programs: true,
            image_paths: paths
                .iter()
                .enumerate()
                .map(|(i, p)| ((i as u32, 1), (*p).to_owned()))
                .collect(),
            ..Data::default()
        }
    }

    #[test]
    fn each_program_is_queued_when_it_starts_and_only_then() {
        let mut checker = Checker::default();
        let mut data = running(&["a.exe", "a.exe", "b.exe", ""]);
        assert_eq!(checker.pending(&mut data), ["a.exe", "b.exe"]);
        assert!(checker.pending(&mut data).is_empty());
        // Another copy of a.exe: its file may have been replaced meanwhile.
        data.image_paths.insert((9, 9), "a.exe".into());
        assert_eq!(checker.pending(&mut data), ["a.exe"]);
        // All but the first process end and start again: their files may be
        // new, a.exe's too.
        let mut without = running(&["a.exe"]);
        assert!(checker.pending(&mut without).is_empty());
        assert_eq!(checker.pending(&mut data), ["a.exe", "b.exe"]);
        // Off: nothing is read. On again: everything is.
        data.mark_programs = false;
        assert!(checker.pending(&mut data).is_empty());
        data.mark_programs = true;
        assert_eq!(checker.pending(&mut data).len(), 2);
    }

    #[test]
    fn results_arrive_without_the_checking_thread_touching_the_data() {
        let mut checker = Checker::default();
        let mut data = running(&["a.exe", "b.exe"]);
        let (tx, rx) = mpsc::channel();
        checker.results = Some(rx);
        tx.send(("a.exe".into(), FileTrust::Altered)).unwrap();
        checker.collect(&mut data);
        assert_eq!(data.trust.get("a.exe"), Some(&FileTrust::Altered));
        assert!(checker.results.is_some(), "still checking");
        // A later check of the same file replaces the result.
        tx.send(("a.exe".into(), FileTrust::Signed)).unwrap();
        drop(tx);
        checker.collect(&mut data);
        assert_eq!(data.trust.get("a.exe"), Some(&FileTrust::Signed));
        assert!(checker.results.is_none(), "done");
        // Forgotten with the last process that runs it.
        data.image_paths.clear();
        checker.pending(&mut data);
        assert!(data.trust.is_empty());
    }

    #[test]
    fn turning_the_marks_off_stops_a_check_that_is_under_way() {
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let paths = vec!["a.exe".to_owned(), "b.exe".to_owned()];
        let trust = |_: &str| {
            stop.store(true, Ordering::Relaxed);
            FileTrust::Signed
        };
        check(paths, &stop, |_| true, trust, &tx);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_file_on_a_network_or_removable_drive_is_never_opened() {
        let (tx, rx) = mpsc::channel();
        let path = r"\\server\share\a.exe".to_owned();
        let stop = AtomicBool::new(false);
        check(
            vec![path.clone()],
            &stop,
            |_| false,
            |_| panic!("opened"),
            &tx,
        );
        assert_eq!(rx.try_recv(), Ok((path, FileTrust::Unknown)));
    }
}
