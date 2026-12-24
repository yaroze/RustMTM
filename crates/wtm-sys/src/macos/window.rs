//! The front app, bringing our own forward, and the windows of another
//! process, from the window server's list.
//!
//! A window's "handle" is its number there. Functions for our own window
//! act on the whole app and ignore the handle.

use std::ffi::{CStr, CString, c_char, c_int};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

use crate::ffi::{self, Rect, ServerWindow};

/// The app in front; `None` when there is none.
pub fn foreground_pid() -> Option<u32> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    u32::try_from(app.processIdentifier()).ok()
}

/// Whether a window covers a whole display, menu bar included.
fn covers(window: &Rect, displays: &[Rect]) -> bool {
    displays.iter().any(|d| {
        window.x <= d.x
            && window.y <= d.y
            && window.x + window.w >= d.x + d.w
            && window.y + window.h >= d.y + d.h
    })
}

/// The front app and whether a window of it covers its whole display (a
/// game, a full-screen video or presentation).
pub fn foreground_fullscreen() -> Option<(u32, bool)> {
    let pid = foreground_pid()?;
    let displays = ffi::displays();
    let full = ffi::server_windows(true)
        .iter()
        .any(|w| w.pid == pid && w.layer == 0 && covers(&w.bounds, &displays));
    Some((pid, full))
}

/// Another copy of this program: its process ID stands for its window.
pub fn find_other(_title: &str) -> Option<(isize, u32)> {
    let own = std::process::id();
    let name = std::env::current_exe().ok()?;
    let name = name.file_name()?.to_str()?;
    crate::process::ProcessSnapshotter::new()
        .snapshot()
        .ok()?
        .into_iter()
        .find(|p| p.pid != own && p.name == name)
        .map(|p| (0, p.pid))
}

/// A locked file held for the life of the process, so a second copy can
/// tell that one already runs.
#[derive(Debug)]
pub struct InstanceLock {
    _file: Option<std::fs::File>,
}

/// Takes the lock `name`, one per account. `None` when another process
/// holds it. Should the lock not be creatable at all, the caller gets one
/// that holds nothing rather than refusing to start.
pub fn single_instance(name: &str) -> Option<InstanceLock> {
    let path = lock_path(name);
    let Ok(file) = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    else {
        return Some(InstanceLock { _file: None });
    };
    // SAFETY: a live descriptor.
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock;
    (!taken).then_some(InstanceLock { _file: Some(file) })
}

fn lock_path(name: &str) -> std::path::PathBuf {
    let name = name.replace(['/', '\\'], "-");
    std::env::temp_dir().join(format!("{name}.lock"))
}

unsafe extern "C" {
    fn notify_post(name: *const c_char) -> u32;
    fn notify_register_file_descriptor(
        name: *const c_char,
        descriptor: *mut c_int,
        flags: c_int,
        token: *mut c_int,
    ) -> u32;
}

/// The system notifications of the copies that share the lock `name`: `what`
/// is "show", which asks for the window, or "shown", the answer. Unlike
/// Apple events they need no permission, and they reach a copy that runs as
/// root.
fn notification(what: &str, name: &str) -> Option<CString> {
    CString::new(format!("com.rustmtm.{what}{}", lock_path(name).display())).ok()
}

fn post(notification: &CStr) -> bool {
    // SAFETY: a NUL-terminated name.
    unsafe { notify_post(notification.as_ptr()) == 0 }
}

/// A file with one token to read for each time `notification` is posted
/// from now on. The registration lasts as long as the process.
fn listen(notification: &CStr) -> Option<std::fs::File> {
    let (mut descriptor, mut token) = (-1, 0);
    // SAFETY: a NUL-terminated name and valid places for both results.
    let status = unsafe {
        notify_register_file_descriptor(
            notification.as_ptr(),
            &raw mut descriptor,
            0,
            &raw mut token,
        )
    };
    if status != 0 || descriptor < 0 {
        return None;
    }
    // SAFETY: the call just opened it for us.
    Some(unsafe { OwnedFd::from_raw_fd(descriptor) }.into())
}

/// Asks the copy that holds the lock `name` to show its window. Says whether
/// it answered in time; one that hangs, or is stuck while it ends, does not.
pub fn ask_to_show(name: &str, within: std::time::Duration) -> bool {
    let (Some(show), Some(shown)) = (notification("show", name), notification("shown", name))
    else {
        return false;
    };
    let Some(answers) = listen(&shown) else {
        return false;
    };
    if !post(&show) {
        return false;
    }
    let mut answer = libc::pollfd {
        fd: answers.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let within = c_int::try_from(within.as_millis()).unwrap_or(c_int::MAX);
    // SAFETY: one valid entry, whose descriptor `answers` keeps open.
    unsafe { libc::poll(&raw mut answer, 1, within) == 1 }
}

/// The requests made with `ask_to_show`. They wait here from the start, so
/// one that comes while the window is still being made is not lost.
#[derive(Debug)]
pub struct ShowRequests {
    requests: std::fs::File,
    shown: CString,
}

/// Tells the copy that asked that the window is there.
#[derive(Debug)]
pub struct Shown(CString);

impl Shown {
    pub fn tell(self) {
        post(&self.0);
    }
}

impl ShowRequests {
    /// `None` when the system refuses.
    pub fn listen(name: &str) -> Option<Self> {
        Some(Self {
            requests: listen(&notification("show", name)?)?,
            shown: notification("shown", name)?,
        })
    }

    /// Calls `show` for each request, on a thread of its own.
    pub fn answer(mut self, show: impl Fn(Shown) + Send + 'static) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("show requests".into())
            .spawn(move || {
                // Each request is the registration's token.
                let mut token = [0; 4];
                while self.requests.read_exact(&mut token).is_ok() {
                    show(Shown(self.shown.clone()));
                }
            })
            .map(drop)
    }
}

/// Where `terminated` writes a byte for each SIGTERM.
static TERMINATED: AtomicI32 = AtomicI32::new(-1);

extern "C" fn terminated(_: c_int) {
    // SAFETY: `write` may be called in a signal handler; the pipe is never
    // closed.
    unsafe { libc::write(TERMINATED.load(Ordering::Relaxed), [0u8].as_ptr().cast(), 1) };
}

/// Calls `on_end`, on a thread of its own, when something asks this process
/// to end (SIGTERM), such as the installer. macOS itself closes the window
/// like the user would, which the window library reports. Works once per
/// process; there is no window to return.
pub fn watch_session_end(on_end: impl Fn() + Send + 'static) -> Option<isize> {
    let (mut signals, writer) = std::io::pipe().ok()?;
    TERMINATED
        .compare_exchange(
            -1,
            writer.into_raw_fd(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .ok()?;
    std::thread::Builder::new()
        .name("session end".into())
        .spawn(move || {
            while signals.read_exact(&mut [0]).is_ok() {
                on_end();
            }
        })
        .ok()?;
    let handler: extern "C" fn(c_int) = terminated;
    // SAFETY: the handler only writes to the pipe made above.
    unsafe { libc::signal(libc::SIGTERM, handler as libc::sighandler_t) };
    None
}

/// Ends this process after `time` if it is still there: macOS's own cleanup
/// at the end of a program can hang, and a copy stuck there would keep the
/// lock and its window.
pub fn end_within(time: std::time::Duration) {
    let _ = std::thread::Builder::new()
        .name("end".into())
        .spawn(move || {
            std::thread::sleep(time);
            // SAFETY: ends the process at once, without that cleanup.
            unsafe { libc::_exit(0) }
        });
}

/// Accent changes are not announced; the color is read at start.
pub fn watch_accent_change(_on_change: impl Fn() + Send + 'static) {}

pub fn accent_change_epoch() -> u64 {
    0
}

/// A top-level window of a process, as System Informer's Windows tab shows
/// it. The title often names a document, a mail or a web page, so `Debug`
/// leaves it out.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct WindowInfo {
    pub handle: isize,
    /// The thread that created it and runs its messages.
    pub tid: u32,
    pub title: String,
    /// The window class, such as "Chrome_WidgetWin_1" or "Notepad".
    pub class: String,
    pub visible: bool,
    pub minimized: bool,
    /// Its thread has not handled messages for several seconds.
    pub hung: bool,
}

impl std::fmt::Debug for WindowInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowInfo")
            .field("handle", &self.handle)
            .field("tid", &self.tid)
            .field(
                "title",
                &format_args!("({} characters)", self.title.chars().count()),
            )
            .field("class", &self.class)
            .field("visible", &self.visible)
            .field("minimized", &self.minimized)
            .field("hung", &self.hung)
            .finish()
    }
}

/// The windows of `pid` in this login session, front to back. Titles need
/// the Screen Recording permission; without it they are empty.
pub fn windows_of(pid: u32) -> Vec<WindowInfo> {
    // Windows belong to an app's main thread, its first one.
    let tid = crate::process::ProcessSnapshotter::new()
        .threads(pid)
        .ok()
        .and_then(|t| Some(t.first()?.tid))
        .unwrap_or(0);
    ffi::server_windows(false)
        .into_iter()
        .filter(|w| w.pid == pid && w.layer == 0)
        .take(MOST_WINDOWS)
        .map(|w| WindowInfo {
            handle: w.number as isize,
            tid,
            title: w.title,
            class: String::new(),
            visible: w.on_screen,
            minimized: false,
            hung: false,
        })
        .collect()
}

/// Windows at most per process.
const MOST_WINDOWS: usize = 5_000;

/// The first of `windows`, listed front to back, that is under the point.
fn window_at(windows: &[ServerWindow], (x, y): (f64, f64)) -> Option<&ServerWindow> {
    windows.iter().find(|w| {
        let b = &w.bounds;
        w.layer == 0 && x >= b.x && y >= b.y && x < b.x + b.w && y < b.y + b.h
    })
}

/// The process owning the window under the mouse pointer. `None` over the
/// bare desktop.
pub fn process_at_pointer() -> Option<u32> {
    let point = ffi::pointer()?;
    window_at(&ffi::server_windows(true), point).map(|w| w.pid)
}

/// The process and thread that own window `raw`; `None` once it is gone.
pub fn window_owner(raw: isize) -> Option<(u32, u32)> {
    let window = ffi::server_windows(false)
        .into_iter()
        .find(|w| w.number as isize == raw)?;
    let threads = crate::process::ProcessSnapshotter::new()
        .threads(window.pid)
        .unwrap_or_default();
    Some((window.pid, threads.first().map_or(0, |t| t.tid)))
}

/// Brings the app that owns window `raw` to the front.
pub fn switch_to(raw: isize) -> bool {
    window_owner(raw)
        .and_then(|(pid, _)| {
            NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32)
        })
        .is_some_and(|app| {
            app.unhide();
            app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
        })
}

/// Shows this app in front of the others.
pub fn bring_to_front(_raw: isize) -> bool {
    let app = NSRunningApplication::currentApplication();
    app.unhide();
    app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
}

/// Whether a point lies on a connected display.
pub fn on_a_monitor(x: i32, y: i32) -> bool {
    let (x, y) = (f64::from(x), f64::from(y));
    ffi::displays()
        .iter()
        .any(|d| x >= d.x && y >= d.y && x < d.x + d.w && y < d.y + d.h)
}

pub fn is_topmost(_raw: isize) -> bool {
    false
}

/// Only an app itself can keep its window above others.
pub fn set_topmost(_raw: isize, _on: bool) {}

pub fn release_topmost(_raw: isize) {}

/// Hides this app, as Command-H does.
pub fn hide(_raw: isize) {
    NSRunningApplication::currentApplication().hide();
}

/// The Dock shows the app bundle's icon by itself.
pub fn use_exe_icon(_raw: isize) -> bool {
    true
}

pub fn is_visible(_raw: isize) -> bool {
    !NSRunningApplication::currentApplication().isHidden()
}

pub fn is_minimized(_raw: isize) -> bool {
    false
}

/// The accent color chosen in System Settings, as `[r, g, b]`.
pub fn system_accent_color() -> Option<[u8; 3]> {
    // "Multicolor", the default, leaves the key out and shows as blue.
    Some(match ffi::global_preference("AppleAccentColor") {
        Some(-1) => [140, 140, 140],
        Some(0) => [255, 82, 87],
        Some(1) => [247, 130, 27],
        Some(2) => [255, 198, 0],
        Some(3) => [98, 186, 70],
        Some(5) => [165, 80, 167],
        Some(6) => [247, 79, 158],
        _ => [0, 122, 255],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn full_screen_covers_a_whole_display() {
        let displays = [at(0.0, 0.0, 1512.0, 982.0), at(1512.0, 0.0, 1920.0, 1080.0)];
        assert!(covers(&at(1512.0, 0.0, 1920.0, 1080.0), &displays));
        assert!(!covers(&at(0.0, 37.0, 1512.0, 945.0), &displays));
    }

    #[test]
    fn a_copy_that_answers_is_shown_and_one_that_hangs_is_not_waited_for() {
        use std::time::Duration;
        let name = format!("wtm-show-{}", std::process::id());
        let short = Duration::from_millis(300);
        assert!(!ask_to_show(&name, short), "nobody runs");

        let hung = ShowRequests::listen(&name).unwrap();
        hung.answer(drop).unwrap();
        assert!(!ask_to_show(&name, short), "it runs, but does not answer");

        // The request comes before anything answers.
        let starting = ShowRequests::listen(&name).unwrap();
        let asked = {
            let name = name.clone();
            std::thread::spawn(move || ask_to_show(&name, Duration::from_secs(5)))
        };
        std::thread::sleep(short);
        starting.answer(Shown::tell).unwrap();
        assert!(asked.join().unwrap());
        assert!(ask_to_show(&name, Duration::from_secs(5)), "again");
        assert!(!ask_to_show(&format!("{name}-other"), short));
    }

    #[test]
    fn a_request_to_end_is_reported_and_does_not_end_the_process() {
        let (ended, requests) = std::sync::mpsc::channel();
        watch_session_end(move || ended.send(()).unwrap());
        for _ in 0..2 {
            // SAFETY: the handler for it was just set.
            unsafe { libc::raise(libc::SIGTERM) };
            requests
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("reported");
        }
    }

    #[test]
    fn a_name_locks_once() {
        let name = format!("wtm-instance-{}", std::process::id());
        let first = single_instance(&name).unwrap();
        assert!(single_instance(&name).is_none());
        drop(first);
        assert!(single_instance(&name).is_some());
        let _ = std::fs::remove_file(std::env::temp_dir().join(format!("{name}.lock")));
    }
}
