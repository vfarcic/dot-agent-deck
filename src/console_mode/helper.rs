//! The helper process that reads a pane's console mode from inside that
//! console (PRD #2828): `dot-agent-deck console-mode-reader`, run by the daemon
//! alone. It answers one question per line and ends when its stdin does,
//! which happens however the daemon ends.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::process::ExitCode;
use std::ptr;

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    FreeConsole, GetConsoleMode, GetConsoleProcessList, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Threading::TerminateProcess;

use super::{Answer, FORMAT, Hello, Link, Request};
use crate::platform::proc::{pin_process, process_start_of, spawn_detached};

/// The hidden subcommand this program is started as.
pub const SUBCOMMAND: &str = "console-mode-reader";

/// Start a helper: this program, with two pipes and nothing else of this
/// process's.
pub(super) fn start() -> io::Result<Link> {
    let (theirs_in, requests) = io::pipe()?;
    let (answers, theirs_out) = io::pipe()?;
    let helper = spawn_detached(
        &std::env::current_exe()?,
        &[SUBCOMMAND.into()],
        Some(theirs_in.as_handle()),
        Some(theirs_out.as_handle()),
    )?;
    Ok(Link {
        requests: Box::new(requests),
        answers: Box::new(BufReader::new(answers)),
        end: Box::new(move || {
            // SAFETY: the handle this process got when it started the helper,
            // open until this closure is dropped. Ending one that has ended
            // fails and changes nothing.
            unsafe { TerminateProcess(helper.process.as_raw_handle() as HANDLE, 1) };
        }),
    })
}

/// The helper itself.
pub fn run() -> ExitCode {
    let streams = crate::platform::stdio::take_stdin()
        .and_then(|stdin| Ok((File::from(stdin), crate::platform::stdio::raw_stdout()?)));
    let Ok((requests, mut answers)) = streams else {
        return ExitCode::FAILURE;
    };
    let mut say = |line: serde_json::Result<String>| -> io::Result<()> {
        let mut line = line?;
        line.push('\n');
        answers.write_all(line.as_bytes())
    };
    if say(serde_json::to_string(&Hello { format: FORMAT })).is_err() {
        return ExitCode::FAILURE;
    }
    for line in BufReader::new(requests).lines() {
        let Some(request) = line.ok().and_then(|line| serde_json::from_str(&line).ok()) else {
            return ExitCode::FAILURE;
        };
        let read = read(&request);
        // A console that could not be let go of would be taken for the next
        // pane's, so this helper answers nothing more after it.
        let stuck = matches!(read, Err(Failed::Detach));
        let Request {
            nonce,
            generation,
            pid,
            start,
            ..
        } = request;
        let (mode, error) = match read {
            Ok(mode) => (Some(mode), None),
            Err(failed) => (None, Some(format!("{failed:?}"))),
        };
        let answer = Answer {
            nonce,
            generation,
            pid,
            start,
            line: mode.map(|mode| mode & ENABLE_LINE_INPUT != 0),
            echo: mode.map(|mode| mode & ENABLE_ECHO_INPUT != 0),
            vt: mode.map(|mode| mode & ENABLE_VIRTUAL_TERMINAL_INPUT != 0),
            error,
        };
        if say(serde_json::to_string(&answer)).is_err() || stuck {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Why there is no reading, as the daemon's log shows it.
#[derive(Debug)]
enum Failed {
    /// The process is gone, or its number names another one.
    Gone,
    Attach(#[allow(dead_code)] Option<i32>),
    /// The console's processes are not the ones asked for.
    OtherConsole,
    Input(#[allow(dead_code)] Option<i32>),
    Detach,
}

/// The input mode of the console `request` names.
fn read(request: &Request) -> Result<u32, Failed> {
    // Held, so the number keeps naming this process.
    let held = pin_process(request.pid).map_err(|_| Failed::Gone)?;
    if held.is_none() || process_start_of(request.pid) != Some(request.start) {
        return Err(Failed::Gone);
    }
    // SAFETY: takes a process id. This process has no console: it was started
    // without one, and lets go of each before the next.
    if unsafe { AttachConsole(request.pid) } == 0 {
        return Err(Failed::Attach(io::Error::last_os_error().raw_os_error()));
    }
    // Ctrl-C in the pane reaches every process of its console, this one too
    // for now. An attach starts with the default handling, which is to end.
    // SAFETY: a null handler with `1` is the documented way to ignore it.
    unsafe { SetConsoleCtrlHandler(None, 1) };
    let mode = attached(request);
    // SAFETY: takes nothing, and lets go of the console attached above.
    if unsafe { FreeConsole() } == 0 {
        return Err(Failed::Detach);
    }
    mode
}

/// [`read`], once attached.
fn attached(request: &Request) -> Result<u32, Failed> {
    let processes = console_processes();
    if !processes.contains(&request.pid) || request.not.is_some_and(|pid| processes.contains(&pid))
    {
        return Err(Failed::OtherConsole);
    }
    let failed = || Failed::Input(io::Error::last_os_error().raw_os_error());
    let name: Vec<u16> = "CONIN$\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated name, and null where the call takes nothing.
    let input = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if input == INVALID_HANDLE_VALUE {
        return Err(failed());
    }
    // SAFETY: a fresh handle of this process's own, owned once.
    let input = unsafe { OwnedHandle::from_raw_handle(input as RawHandle) };
    let mut mode = 0;
    // SAFETY: an open console input, and a stack value the call writes.
    if unsafe { GetConsoleMode(input.as_raw_handle() as HANDLE, &mut mode) } == 0 {
        return Err(failed());
    }
    Ok(mode)
}

/// The processes of the console this one is attached to.
fn console_processes() -> Vec<u32> {
    let mut list = vec![0u32; 64];
    loop {
        // SAFETY: `list` has the length it is passed with.
        let count = unsafe { GetConsoleProcessList(list.as_mut_ptr(), list.len() as u32) } as usize;
        if count <= list.len() {
            list.truncate(count);
            return list;
        }
        // Too small: nothing was written, and `count` is what it takes.
        list.resize(count + 16, 0);
    }
}
