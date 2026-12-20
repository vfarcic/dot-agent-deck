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
