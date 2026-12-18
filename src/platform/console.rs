//! The Windows console calls `dot-agent-deck wrap` makes when it runs an agent
//! on a console of its own (PRD #164 item 6): its own console's modes, raw
//! keystrokes read from it, its size, and its answer to Ctrl-C.
//!
//! `wrap`'s inner console is a pseudoconsole `portable-pty` creates; this
//! module covers only the console the wrapper itself was started on, so the
//! wrapper's own code holds no `unsafe`.

use std::io;
use std::os::windows::io::{AsRawHandle, RawHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, CTRL_BREAK_EVENT, CTRL_C_EVENT, ENABLE_ECHO_INPUT,
    ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleScreenBufferInfo, ReadConsoleW,
    SetConsoleCtrlHandler, SetConsoleMode,
};

fn handle_of(stream: &impl AsRawHandle) -> HANDLE {
    stream.as_raw_handle() as HANDLE
}

/// The mode of the console `handle` names, or `None` when it names no console.
fn mode_of(handle: HANDLE) -> Option<CONSOLE_MODE> {
    let mut mode: CONSOLE_MODE = 0;
    // SAFETY: `mode` is a valid out-pointer; a handle that is not a console
    // (or not a handle) makes the call fail, which is the answer `None`.
    (unsafe { GetConsoleMode(handle, &mut mode) } != 0).then_some(mode)
}

/// Sets `mode` on the console `handle` names, and whether that worked.
fn set_mode(handle: HANDLE, mode: CONSOLE_MODE) -> bool {
    // SAFETY: no pointer; a handle that is not a console makes the call fail.
    unsafe { SetConsoleMode(handle, mode) != 0 }
}

/// The wrapper's own console, switched so the agent's terminal passes through
/// it untouched, and switched back when this is dropped.
///
/// - **Input** (when stdin is a console): line input, echo and processed input
///   off, so each key, Ctrl-C included (as byte `0x03`), reaches the wrapper as
///   it is typed instead of as a signal to every process on the console; and
///   virtual-terminal input on, so arrow and function keys arrive as the escape
///   sequences a pseudoconsole reads.
/// - **Output** (stdout and stderr, each when it is a console): virtual-terminal
///   processing on, so the escape sequences the agent's pseudoconsole writes are
///   drawn rather than printed.
pub struct ConsoleModes {
    saved: Vec<(RawHandle, CONSOLE_MODE)>,
}

// SAFETY: the saved handles are the process's standard handles, which are not
// thread-affine; the guard only calls `SetConsoleMode` with them on drop.
unsafe impl Send for ConsoleModes {}

impl ConsoleModes {
    /// Switch every standard stream that is a console. A stream whose mode
    /// cannot be changed is left as it was.
    pub fn enter() -> Self {
        let mut saved = Vec::new();
        let stdin = handle_of(&io::stdin());
        if let Some(mode) = mode_of(stdin) {
            let raw = (mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            // A console too old for virtual-terminal input still gets raw keys.
            if set_mode(stdin, raw) || set_mode(stdin, raw & !ENABLE_VIRTUAL_TERMINAL_INPUT) {
                saved.push((stdin as RawHandle, mode));
            }
        }
        for output in [handle_of(&io::stdout()), handle_of(&io::stderr())] {
            if let Some(mode) = mode_of(output)
                && mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING == 0
                && set_mode(output, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
            {
                saved.push((output as RawHandle, mode));
            }
        }
        Self { saved }
    }
}

impl Drop for ConsoleModes {
    fn drop(&mut self) {
        for (handle, mode) in self.saved.drain(..).rev() {
            set_mode(handle as HANDLE, mode);
        }
    }
}

/// Keystrokes read from the wrapper's own console input, as UTF-8 bytes.
///
/// `std::io::stdin` reads a console the same way, but ends the input at a
/// Ctrl-Z, which a person typing into an agent may well mean as a key.
pub struct ConsoleInput {
    handle: RawHandle,
    /// The first half of a surrogate pair whose second half the next read
    /// brings.
    pending_high: Option<u16>,
}

// SAFETY: the handle is the process's standard input, which is not
// thread-affine; only the one thread that owns this reads from it.
unsafe impl Send for ConsoleInput {}

impl ConsoleInput {
    /// Stdin, when it is a console.
    pub fn stdin() -> Option<Self> {
        let handle = handle_of(&io::stdin());
        mode_of(handle).map(|_| Self {
            handle: handle as RawHandle,
            pending_high: None,
        })
    }

    /// Wait for keys and answer them as UTF-8. Empty when the console gave only
    /// half of a surrogate pair.
    pub fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut units = [0u16; 1024];
        let mut read: u32 = 0;
        // SAFETY: the buffer is passed with its length in UTF-16 units and
        // `read` is a valid out-pointer; a null read control is allowed.
        let ok = unsafe {
            ReadConsoleW(
                self.handle as HANDLE,
                units.as_mut_ptr().cast(),
                units.len() as u32,
                &mut read,
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut text: Vec<u16> = self.pending_high.take().into_iter().collect();
        text.extend_from_slice(&units[..read as usize]);
        if let Some(&last) = text.last()
            && (0xD800..0xDC00).contains(&last)
        {
            self.pending_high = text.pop();
        }
        Ok(String::from_utf16_lossy(&text).into_bytes())
    }
}

/// The size, in rows and columns, of the visible window of the console that
/// `stream` writes to, or `None` when it is not a console.
pub fn window_size(stream: &impl AsRawHandle) -> Option<(u16, u16)> {
    // SAFETY: a plain-old-data struct of integers, for which all zeroes is a
    // valid value.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid out-pointer; a handle that is not a console
    // makes the call fail.
    if unsafe { GetConsoleScreenBufferInfo(handle_of(stream), &mut info) } == 0 {
        return None;
    }
    let window = info.srWindow;
    let rows = i32::from(window.Bottom) - i32::from(window.Top) + 1;
    let cols = i32::from(window.Right) - i32::from(window.Left) + 1;
    Some((u16::try_from(rows).ok()?, u16::try_from(cols).ok()?)).filter(|(r, c)| *r > 0 && *c > 0)
}

/// Answers Ctrl-C and Ctrl-Break for this process by doing nothing, and every
/// other console event (the window closing, logoff, shutdown) as Windows does
/// by default.
unsafe extern "system" fn survive_ctrl_c(event: u32) -> windows_sys::core::BOOL {
    i32::from(event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT)
}

/// Keep this process running when Ctrl-C or Ctrl-Break reaches its console, so
/// the wrapper outlives the key the agent it shares the console with is meant
/// to get, and reports the agent's exit. Closing the window still ends the
/// process.
pub fn survive_ctrl_c_and_break() -> io::Result<()> {
    // SAFETY: the handler is a `'static` function that touches no state.
    if unsafe { SetConsoleCtrlHandler(Some(survive_ctrl_c), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
