//! Starting the helper programs the deck runs for itself: `git`, `gh`, a
//! version probe (PRD #2828).
//!
//! The daemon has no console on Windows (`super::detach`), and a console
//! program started by a process without one gets a console of its own: a
//! window on the user's desktop, and tens of milliseconds to make it.
//! `CREATE_NO_WINDOW` gives it one without a window instead.
//!
//! A process that has a console, such as the CLI in a terminal, is left as it
//! is: its helpers share that terminal, so Ctrl-C there still reaches them and
//! one that asks for a password can.
//!
//! Not for an agent in a pane, which is attached to the pane's own console,
//! and not for starting a daemon, which gets no console at all.

/// [`Self::as_helper`] on a command about to be started.
pub(crate) trait HelperCommand {
    /// Start this program without a console window of its own when this
    /// process has no console to share with it. Does nothing on Unix. On
    /// Windows it replaces creation flags set earlier.
    fn as_helper(&mut self) -> &mut Self;
}

impl HelperCommand for std::process::Command {
    fn as_helper(&mut self) -> &mut Self {
        #[cfg(windows)]
        if !has_console() {
            use std::os::windows::process::CommandExt as _;
            self.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        self
    }
}

impl HelperCommand for tokio::process::Command {
    fn as_helper(&mut self) -> &mut Self {
        self.as_std_mut().as_helper();
        self
    }
}

/// Whether this process is attached to a console, with a window or without.
#[cfg(windows)]
fn has_console() -> bool {
    let mut first = 0;
    // SAFETY: `first` is a valid buffer for the one entry announced. The call
    // answers how many processes share the console, and 0 when there is none.
    unsafe { windows_sys::Win32::System::Console::GetConsoleProcessList(&mut first, 1) != 0 }
}
