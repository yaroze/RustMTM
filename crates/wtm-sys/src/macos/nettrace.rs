//! Network bytes per process, from Apple's own `nettop`: the kernel's
//! per-flow counters have no public interface. It needs no root.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long after `nettop` ended another one starts.
const RESTART_AFTER: Duration = Duration::from_secs(5);

/// Bytes received and sent per process since the last [`NetTracer::take`].
pub type Traffic = HashMap<u32, (u64, u64)>;

#[derive(Debug, Default)]
struct Counts {
    /// Each process's totals in the previous listing.
    totals: Traffic,
    /// The first listing only sets the totals.
    primed: bool,
    /// The listing being read.
    current: Traffic,
    moved: Traffic,
}

impl Counts {
    /// Takes one line of `nettop -P -x -J bytes_in,bytes_out`.
    fn line(&mut self, line: &str) {
        let mut cells = line.split(',');
        let name = cells.next().unwrap_or_default();
        if name.is_empty() || name == "time" {
            // The header that starts a listing ends the one before.
            self.finish();
            return;
        }
        let mut number = || cells.next()?.trim().parse::<u64>().ok();
        if let Some(pid) = name.rsplit('.').next().and_then(|p| p.parse().ok())
            && let (Some(received), Some(sent)) = (number(), number())
        {
            self.current.insert(pid, (received, sent));
        }
    }

    fn finish(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let now = std::mem::take(&mut self.current);
        if self.primed {
            for (pid, (received, sent)) in &now {
                let before = self.totals.get(pid).copied().unwrap_or_default();
                let moved = self.moved.entry(*pid).or_default();
                // Totals shrink when flows close.
                moved.0 += received.saturating_sub(before.0);
                moved.1 += sent.saturating_sub(before.1);
            }
        }
        self.totals = now;
        self.primed = true;
    }
}

/// Reads listings until the output ends. A line that is not UTF-8 counts
/// like any other: `nettop` cuts names after some bytes, also in the middle
/// of a letter.
fn read(output: impl Read, counts: &Mutex<Counts>) {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    while matches!(output.read_until(b'\n', &mut line), Ok(1..)) {
        lock(counts).line(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `nettop` until the input closes, which also happens when this process
/// crashes or is killed.
///
/// `nettop` looks for keys on its input. One that is closed or `/dev/null` is
/// always ready to read, and then it takes a whole processor core; one left
/// behind would do so for ever. So its input is a pipe nobody writes to, and
/// the shell ends it when that pipe closes.
const KEEPER: &str = "exec 3<&0; /usr/bin/nettop \"$@\" <&3 & n=$!; exec >/dev/null; \
    read -r _ <&3; kill -9 $n; wait";

/// Ends the shell and its `nettop`.
fn stop(mut child: Child) {
    drop(child.stdin.take());
    let _ = child.wait();
}

/// Starts `nettop` on a terminal of its own: into a pipe it writes only every
/// 16 KB, which takes it many seconds.
fn spawn() -> crate::Result<(Child, File)> {
    let failed = |source| crate::Error::Os {
        call: "nettop",
        source,
    };
    let (mut ours, mut its) = (-1, -1);
    // SAFETY: two valid places for the descriptors; the rest is optional.
    let opened = unsafe {
        libc::openpty(
            &raw mut ours,
            &raw mut its,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if opened != 0 {
        return Err(failed(std::io::Error::last_os_error()));
    }
    // SAFETY: openpty just opened both, and nothing else owns them.
    let (ours, its) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(its)) };
    // No other program this process starts may hold the terminal open.
    for end in [&ours, &its] {
        // SAFETY: an open descriptor and no pointers.
        unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let child = Command::new("/bin/sh")
        .args(["-c", KEEPER, "nettop"])
        .args(["-P", "-x", "-L", "0", "-s", "1", "-J", "bytes_in,bytes_out"])
        .stdin(Stdio::piped())
        .stdout(its)
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    Ok((child, ours.into()))
}

/// Counts network bytes per process while it lives.
#[derive(Debug)]
pub struct NetTracer {
    counts: Arc<Mutex<Counts>>,
    child: Arc<Mutex<Running>>,
}

/// The shell that runs `nettop`, until the tracer is dropped.
#[derive(Debug)]
enum Running {
    Yes(Child),
    Dropped,
}

impl NetTracer {
    /// `name` names the trace on Windows; here it is not used.
    pub fn start(_name: &str) -> crate::Result<Self> {
        let (child, mut output) = spawn()?;
        let counts = Arc::new(Mutex::new(Counts::default()));
        let child = Arc::new(Mutex::new(Running::Yes(child)));
        let (ledger, current) = (counts.clone(), child.clone());
        std::thread::spawn(move || {
            loop {
                read(output, &ledger);
                // It ended by itself, or the tracer was dropped.
                match &mut *lock(&current) {
                    Running::Yes(ended) => {
                        // Closing its input lets the shell end.
                        drop(ended.stdin.take());
                        let _ = ended.wait();
                    }
                    Running::Dropped => return,
                }
                output = loop {
                    std::thread::sleep(RESTART_AFTER);
                    let mut current = lock(&current);
                    if matches!(*current, Running::Dropped) {
                        return;
                    }
                    if let Ok((child, output)) = spawn() {
                        *current = Running::Yes(child);
                        // What passed meanwhile is unknown.
                        let mut counts = lock(&ledger);
                        counts.primed = false;
                        counts.current.clear();
                        break output;
                    }
                };
            }
        });
        Ok(Self { counts, child })
    }

    pub fn take(&self) -> Traffic {
        std::mem::take(&mut lock(&self.counts).moved)
    }
}

impl Drop for NetTracer {
    fn drop(&mut self) {
        let running = std::mem::replace(&mut *lock(&self.child), Running::Dropped);
        if let Running::Yes(child) = running {
            stop(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_what_moved_between_listings() {
        let mut c = Counts::default();
        for line in [
            ",bytes_in,bytes_out,",
            "a.b.42,1000,10,",
            ",bytes_in,bytes_out,",
            "a.b.42,1500,30,",
            "new.7,5,6,",
            ",bytes_in,bytes_out,",
        ] {
            c.line(line);
        }
        assert_eq!(c.moved.get(&42), Some(&(500, 20)));
        assert_eq!(c.moved.get(&7), Some(&(5, 6)));
        assert_eq!(c.moved.len(), 2);
    }

    #[test]
    fn a_name_cut_in_the_middle_of_a_letter_does_not_end_the_reading() {
        let counts = Mutex::new(Counts::default());
        let listings = b",bytes_in,bytes_out,\r\ncut\xc3.7,1,1,\r\nb.42,1000,10,\r\n\
            ,bytes_in,bytes_out,\r\ncut\xc3.7,4,1,\r\nb.42,1500,30,\r\n\
            ,bytes_in,bytes_out,\r\n";
        read(&listings[..], &counts);
        let moved = &lock(&counts).moved;
        assert_eq!(moved.get(&42), Some(&(500, 20)));
        assert_eq!(moved.get(&7), Some(&(3, 0)));
    }

    /// The `nettop` that `tracer`'s shell runs.
    fn nettop_of(tracer: &NetTracer) -> Option<u32> {
        let shell = match &*lock(&tracer.child) {
            Running::Yes(child) => child.id(),
            Running::Dropped => return None,
        };
        crate::process::ProcessSnapshotter::new()
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|p| p.parent_pid == shell && p.name == "nettop")
            .map(|p| p.pid)
    }

    fn within(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
        let end = std::time::Instant::now() + Duration::from_secs(seconds);
        while std::time::Instant::now() < end {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only asks whether the process is there.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    fn cpu_seconds(pid: u32) -> f64 {
        let output = Command::new("/bin/ps")
            .args(["-o", "time=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let time = String::from_utf8(output.stdout).unwrap();
        time.trim().split(':').fold(0.0, |total, part| {
            total * 60.0 + part.parse::<f64>().unwrap()
        })
    }

    #[test]
    fn nettop_reports_every_second_idles_between_and_is_replaced_when_it_ends() {
        let tracer = NetTracer::start("test").unwrap();
        let listed = || lock(&tracer.counts).primed;
        assert!(within(5, listed), "the first listing is not held back");
        let first = nettop_of(&tracer).unwrap();

        let before = cpu_seconds(first);
        std::thread::sleep(Duration::from_secs(3));
        let used = cpu_seconds(first) - before;
        assert!(
            used < 0.6,
            "it waits for the next second, not {used} s of 3"
        );

        // SAFETY: our own child's child.
        unsafe { libc::kill(first as i32, libc::SIGKILL) };
        assert!(within(10, || nettop_of(&tracer).is_some_and(|p| p != first)));
        assert!(within(5, listed), "it reports again");
        let second = nettop_of(&tracer).unwrap();
        drop(tracer);
        assert!(!alive(first) && !alive(second), "none is left behind");
    }

    #[test]
    fn nettop_ends_with_the_process_that_started_it() {
        let tracer = NetTracer::start("test").unwrap();
        assert!(within(5, || nettop_of(&tracer).is_some()));
        let nettop = nettop_of(&tracer).unwrap();
        // The system closes the pipe like this when a process is killed.
        if let Running::Yes(child) = &mut *lock(&tracer.child) {
            drop(child.stdin.take());
        }
        assert!(within(3, || !alive(nettop)));
    }
}
