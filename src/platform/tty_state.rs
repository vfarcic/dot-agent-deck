//! The line settings of the terminal this process was started on, read before
//! a child is given the terminal and put back when the child dies without
//! restoring them itself (a killed `ssh -t` leaves echo and line input off).

/// The settings [`Self::capture`] read. Holds nothing when the standard
/// streams are no terminal, and then [`Self::restore`] does nothing.
pub struct TtyState(Saved);

#[cfg(unix)]
type Saved = Option<libc::termios>;
#[cfg(windows)]
type Saved = super::console::SavedModes;

#[cfg(unix)]
impl TtyState {
    pub fn capture() -> Self {
        // SAFETY: `termios` is plain data, and `tcgetattr` fills it or fails.
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        let read = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } == 0;
        Self(read.then_some(termios))
    }

    pub fn restore(&self) {
        if let Some(termios) = &self.0 {
            // SAFETY: `termios` was filled by `tcgetattr` for this descriptor.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, termios) };
        }
    }
}

#[cfg(windows)]
impl TtyState {
    pub fn capture() -> Self {
        Self(super::console::SavedModes::capture())
    }

    pub fn restore(&self) {
        self.0.restore();
    }
}

/// Make this process's terminal act on the escape sequences written to stdout,
/// and say whether it does. Unix terminals do without asking. A Windows
/// console has to be told, and prints them as text otherwise; the setting
/// lasts until [`TtyState::restore`] puts the earlier one back.
pub fn make_stdout_read_escape_sequences() -> bool {
    #[cfg(windows)]
    {
        super::console::make_stdout_read_escape_sequences()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Keep this process running when Ctrl-Break is pressed on its Windows
/// console, until the answer is dropped (PRD #2828).
///
/// Windows delivers that key as a signal to the programs on the console and
/// never as input, so a pane's program, on a console of its own, hears nothing
/// of it. Left at its default it ends the process on the spot, which leaves
/// the terminal in the modes a TUI set. Ctrl-C keeps its meaning. Elsewhere
/// there is no such key and this does nothing.
#[must_use = "dropping it makes Ctrl-Break end the process again"]
pub fn ignore_ctrl_break() -> CtrlBreakIgnored {
    #[cfg(windows)]
    if let Err(e) = super::console::ignore_ctrl_break(true) {
        tracing::warn!("Ctrl-Break will end this program: {e}");
    }
    CtrlBreakIgnored
}

/// See [`ignore_ctrl_break`].
pub struct CtrlBreakIgnored;

impl Drop for CtrlBreakIgnored {
    fn drop(&mut self) {
        #[cfg(windows)]
        let _ = super::console::ignore_ctrl_break(false);
    }
}
