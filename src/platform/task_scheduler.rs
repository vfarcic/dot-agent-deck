//! PRD #164: reading a Task Scheduler task's owner and permissions, and its
//! definition.
//!
//! `schtasks` reports neither of the first two, so this asks the Task Scheduler service over
//! its COM interface. `daemon install` and `daemon uninstall` need them before
//! they touch a task ([`crate::daemon_service`]): the task library's root
//! folder is shared by every account, so a task of the deck's name may be one
//! somebody else registered.

use std::io;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TaskScheduler};
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;

/// `OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION`.
const OWNER_AND_DACL: i32 = 0x1 | 0x4;

/// The owner and DACL of the task `name` in the root folder, as SDDL, or
/// `None` when there is no such task. A task this user may not read is an
/// error.
pub(crate) fn security_descriptor(name: &str) -> io::Result<Option<String>> {
    on_own_thread(|| security_descriptor_here(name))
}

/// The XML definition of the task `name` in the root folder, or `None` when there
/// is no such task. `schtasks /Query /XML` prints it in the console's code page on
/// some builds, which loses characters a path can have.
pub(crate) fn definition(name: &str) -> io::Result<Option<String>> {
    on_own_thread(|| {
        with_root_folder(|root| {
            // SAFETY: as in `security_descriptor_here`.
            let task = match unsafe { root.GetTask(&BSTR::from(format!("\\{name}"))) } {
                Ok(task) => task,
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
                Err(e) => return Err(e),
            };
            // SAFETY: `task` is a live interface pointer.
            unsafe { task.Xml() }.map(|xml| Some(xml.display().to_string()))
        })
    })
}

/// Run `f` on a thread of its own: COM is initialised per thread, and the caller's
/// may be in an apartment of another kind.
fn on_own_thread<T: Send>(f: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(f)
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("reading the task panicked")))
    })
}

/// [`security_descriptor`] on this thread, which must not have initialised COM.
pub(crate) fn security_descriptor_here(name: &str) -> io::Result<Option<String>> {
    with_root_folder(|root| {
        // SAFETY: `root` is a live interface pointer and the string outlives
        // the call.
        let task = match unsafe { root.GetTask(&BSTR::from(format!("\\{name}"))) } {
            Ok(task) => task,
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
            Err(e) => return Err(e),
        };
        // SAFETY: `task` is a live interface pointer.
        unsafe { task.GetSecurityDescriptor(OWNER_AND_DACL) }
            .map(|sddl| Some(sddl.display().to_string()))
    })
}

/// Run `f` on the task library's root folder, with COM initialised on this
/// thread for the duration.
fn with_root_folder<T>(f: impl FnOnce(&ITaskFolder) -> windows::core::Result<T>) -> io::Result<T> {
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: balances the successful `CoInitializeEx` below, on the
            // same thread, after every interface pointer is dropped.
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: called once per use of this function on this thread; a failure
    // is returned and not balanced.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(io::Error::from)?;
    let _com = Com;
    let nothing = VARIANT::default();
    // SAFETY: COM is initialised on this thread, and the arguments are live
    // for each call. Four empty variants mean this machine and this user.
    let root = unsafe {
        CoCreateInstance::<_, ITaskService>(&TaskScheduler, None, CLSCTX_INPROC_SERVER).and_then(
            |service| {
                service.Connect(&nothing, &nothing, &nothing, &nothing)?;
                service.GetFolder(&BSTR::from("\\"))
            },
        )
    }
    .map_err(io::Error::from)?;
    f(&root).map_err(io::Error::from)
}

/// Register `xml` as the task `name`, replacing one of that name, on this
/// thread and as the account it is impersonating: what `schtasks /Create /XML
/// /F` does. `sddl` is the security descriptor asked for; `None` leaves it to
/// Task Scheduler, as `schtasks` does.
#[cfg(test)]
pub(crate) fn register_here(name: &str, xml: &str, sddl: Option<&str>) -> io::Result<()> {
    use windows::Win32::System::TaskScheduler::{
        TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
    };

    let sddl = sddl.map_or_else(VARIANT::default, |sddl| VARIANT::from(BSTR::from(sddl)));
    with_root_folder(|root| {
        // SAFETY: `root` is a live interface pointer and every argument
        // outlives the call.
        unsafe {
            root.RegisterTask(
                &BSTR::from(format!("\\{name}")),
                &BSTR::from(xml),
                TASK_CREATE_OR_UPDATE.0,
                &VARIANT::default(),
                &VARIANT::default(),
                TASK_LOGON_INTERACTIVE_TOKEN,
                &sddl,
            )
        }
        .map(drop)
    })
}

/// Disable the task `name`, then delete it, each as [`register_here`] would:
/// whether each was allowed.
#[cfg(test)]
pub(crate) fn disable_then_delete_here(name: &str) -> (io::Result<()>, io::Result<()>) {
    let path = BSTR::from(format!("\\{name}"));
    // SAFETY (both): the interface pointers are live and the string outlives
    // each call.
    let disabled = with_root_folder(|root| unsafe {
        root.GetTask(&path)?
            .SetEnabled(windows::Win32::Foundation::VARIANT_FALSE)
    });
    let deleted = with_root_folder(|root| unsafe { root.DeleteTask(&path, 0) });
    (disabled, deleted)
}
