//! A process a test follows, told by its pid and by when it started (PRD
//! #2828). A pid alone does not say which process it is: once a process has
//! ended, the system gives its pid to a new one, Windows often at once.

#![allow(dead_code)] // Each test file uses a different subset.

use dot_agent_deck::platform::proc::process_start_of;

/// Written as `<pid> <start>`, which is how a stand-in tells its test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Process {
    pub pid: u32,
    /// As [`process_start_of`] gives it.
    pub born: u64,
}

impl Process {
    /// The process that has `pid` now. Exact only while something keeps that
    /// process from being replaced: it runs, or its parent holds it.
    pub fn of(pid: u32) -> Option<Self> {
        let born = process_start_of(pid)?;
        Some(Self { pid, born })
    }

    /// This process.
    pub fn current() -> Self {
        Self::of(std::process::id()).expect("when this process started")
    }
}

impl std::fmt::Display for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.pid, self.born)
    }
}

impl std::str::FromStr for Process {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let read = || {
            let (pid, born) = text.trim().split_once(' ')?;
            Some(Self {
                pid: pid.parse().ok()?,
                born: born.parse().ok()?,
            })
        };
        read().ok_or_else(|| format!("not a process: {text:?}"))
    }
}

#[cfg(windows)]
impl Process {
    /// A handle to it, if it is still there. Nothing else gets its pid while
    /// the handle is open.
    pub fn hold(self) -> Option<std::os::windows::io::OwnedHandle> {
        use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        // SAFETY: `OpenProcess` takes no pointer; a null handle is checked below.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, self.pid) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: the handle was just opened, is owned by nobody else and
        // closes once.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // Asked with the handle open, so of the process it is a handle to.
        (process_start_of(self.pid) == Some(self.born)).then_some(handle)
    }

    /// Whether it is running: not exited, whoever holds a handle to it.
    pub fn runs(self) -> bool {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        self.hold().is_some_and(|handle| {
            // SAFETY: the handle is open, with the right to wait on it.
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
        })
    }

    /// End it, if it is still there.
    pub fn end(self) {
        if let Some(_held) = self.hold() {
            let _ = dot_agent_deck::platform::proc::force_kill_pid(self.pid);
        }
    }
}

/// Ends, when dropped, every process it was given that is still running, so a
/// failed test leaves nothing behind.
#[cfg(windows)]
#[derive(Default)]
pub struct Reaper(pub Vec<Process>);

#[cfg(windows)]
impl Drop for Reaper {
    fn drop(&mut self) {
        for process in &self.0 {
            process.end();
        }
    }
}
