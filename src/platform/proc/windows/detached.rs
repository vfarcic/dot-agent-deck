//! Start a process that shares nothing with the one that starts it but the
//! handles it is given (PRD #2828): the witness a hook leaves behind, and the
//! daemon's console reader.
//!
//! `std::process::Command` hands a child every inheritable handle of the
//! starting process, whatever its own stdin and outputs are set to. A hook's
//! stdout and stderr are such handles, and a child that holds them keeps the
//! agent waiting for their end. `CreateProcessW` can be given the exact list
//! instead; the standard library's call for that is not stable yet
//! (`windows_process_extensions_raw_attribute`).

use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
};

/// A process [`spawn_detached`] started.
#[derive(Debug)]
pub struct Detached {
    pub pid: u32,
    /// Keeps the pid from being used again while it is held.
    pub process: OwnedHandle,
}

/// Start `program` with `args`, its stdin `stdin` and its stdout `stdout`
/// (nothing where `None`) and no stderr. It has no console, is its own
/// process group, and inherits those handles and no other, whatever this
/// process holds. It asks for no way out of this process's job.
pub fn spawn_detached(
    program: &Path,
    args: &[OsString],
    stdin: Option<BorrowedHandle<'_>>,
    stdout: Option<BorrowedHandle<'_>>,
) -> io::Result<Detached> {
    let nothing: OwnedHandle = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")?
        .into();
    let nothing = inheritable(&nothing)?;
    let stdin = stdin.map(|handle| inheritable(&handle)).transpose()?;
    let stdout = stdout.map(|handle| inheritable(&handle)).transpose()?;
    let raw = |handle: &Option<OwnedHandle>| {
        handle.as_ref().unwrap_or(&nothing).as_raw_handle() as HANDLE
    };

    // Each handle once: a list that names one twice is refused.
    let mut listed = vec![nothing.as_raw_handle() as HANDLE];
    listed.extend(
        [&stdin, &stdout]
            .into_iter()
            .flatten()
            .map(|handle| handle.as_raw_handle() as HANDLE),
    );
    let attributes = HandleList::new(&listed)?;

    // SAFETY: a plain C struct of integers and pointers, all zeroes valid.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = raw(&stdin);
    startup.StartupInfo.hStdOutput = raw(&stdout);
    startup.StartupInfo.hStdError = nothing.as_raw_handle() as HANDLE;
    startup.lpAttributeList = attributes.list();

    let program = nul_terminated(program.as_os_str())?;
    let mut line = command_line(&program, args)?;
    // SAFETY: as above.
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `program` and `line` are NUL-terminated and outlive the call,
    // which may write into `line`; the null attributes, environment and
    // folder mean "as this process"; `startup` has its true size, and its
    // attribute list and every handle it names live until the call returns.
    let ok = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            ptr::null(),
            ptr::null(),
            &startup.StartupInfo,
            &mut started,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call gives two handles that are this process's to
    // close; each is owned once, here.
    let (process, _thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(started.hProcess as RawHandle),
            OwnedHandle::from_raw_handle(started.hThread as RawHandle),
        )
    };
    Ok(Detached {
        pid: started.dwProcessId,
        process,
    })
}

/// A copy of `handle` a child can inherit, for one call.
fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let mut copy: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo-handle needs no closing, `handle` is open for the
    // call, and `copy` is a stack value the call writes.
    let ok = unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(
            this,
            handle.as_raw_handle() as HANDLE,
            this,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh handle of this process's own, owned once.
    Ok(unsafe { OwnedHandle::from_raw_handle(copy as RawHandle) })
}

/// The attribute list that names the handles a child may inherit.
struct HandleList<'a> {
    /// Words, for the alignment the list needs.
    list: Vec<usize>,
    /// The list keeps a pointer to them.
    _handles: &'a [HANDLE],
}

impl<'a> HandleList<'a> {
    fn new(handles: &'a [HANDLE]) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: the documented way to ask how large the list must be: it
        // fails, and writes `size`.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut list = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: `list` has room for the `size` bytes asked for.
        if unsafe { InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), 1, 0, &mut size) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let list = Self {
            list,
            _handles: handles,
        };
        // SAFETY: the list was set up above for one attribute; the handles
        // are passed with their true size and outlive the list.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.list(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast::<c_void>(),
                std::mem::size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }

    fn list(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list.as_ptr().cast_mut().cast()
    }
}

impl Drop for HandleList<'_> {
    fn drop(&mut self) {
        // SAFETY: set up in `new`, and deleted once.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// `text` as NUL-terminated UTF-16. One that holds a NUL is refused rather
/// than cut there.
fn nul_terminated(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    wide.push(0);
    Ok(wide)
}

/// The command line a C or Rust program splits back into `program` and
/// `args`: each in quotes, a quote in one written `\"`, and the backslashes
/// right before a quote doubled.
fn command_line(program: &[u16], args: &[OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    // The program's own name is read up to the next quote, with no escapes,
    // and a Windows path cannot hold one.
    let mut line = vec![QUOTE];
    line.extend(program.iter().filter(|unit| **unit != 0));
    line.push(QUOTE);
    for arg in args {
        line.extend([b' ' as u16, QUOTE]);
        let mut backslashes = 0;
        for unit in nul_terminated(arg)?.into_iter().filter(|unit| *unit != 0) {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH {
                backslashes + 1
            } else {
                0
            };
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}
