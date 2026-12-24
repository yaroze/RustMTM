//! Why a program does not respond. macOS keeps both which apps hang and what
//! threads wait for to itself.

use std::time::Duration;

/// A window Windows marks as not responding.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HungWindow {
    pub pid: u32,
    pub tid: u32,
    pub title: String,
}

/// What a link of a chain waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WaitKind {
    CriticalSection,
    SendMessage,
    Mutex,
    Alpc,
    Com,
    Thread,
    Process,
    ComActivation,
    Socket,
    Smb,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LinkStatus {
    Running,
    Blocked,
    Owned,
    Abandoned,
    NoAccess,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Link {
    Thread {
        pid: u32,
        tid: u32,
        status: LinkStatus,
    },
    Object {
        kind: WaitKind,
        name: String,
        status: LinkStatus,
    },
}

/// One thread's chain: the thread, what it waits on, who holds that, ...
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Chain {
    pub links: Vec<Link>,
    /// The chain loops back on itself: a deadlock.
    pub cycle: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WaitReport {
    /// Chains of blocked threads, deadlocks first, longest next.
    pub chains: Vec<Chain>,
    pub threads: usize,
    /// Threads asked about (blocked ones); the rest sleep or are idle.
    pub analyzed: usize,
    /// Threads Windows could not analyze in time.
    pub skipped: usize,
    /// Every blocked thread was looked at. When false the counts are only
    /// what was reached before the budget ran out.
    #[serde(default)]
    pub complete: bool,
    /// Nothing was analyzed: earlier walks are still stuck in processes that
    /// do not answer, and no place was free for this one.
    #[serde(default)]
    pub busy: bool,
}

impl WaitReport {
    pub fn deadlocked(&self) -> bool {
        self.chains.iter().any(|c| c.cycle)
    }
}

pub fn hung_windows() -> Vec<HungWindow> {
    Vec::new()
}

pub fn wait_chains(_pid: u32, _budget: Duration) -> crate::Result<WaitReport> {
    Err(crate::unsupported())
}
